#![allow(clippy::unwrap_used, clippy::expect_used)]
// The probe under test is the Node view's; a build without the feature has no Node view to probe.
#![cfg(feature = "node")]
//! `ADR-0018` point 5 under the clock limit `ADR-0010` §3 gives the PHP probe: the
//! Node boot probe waits `BLASTIT_PROBE_TIMEOUT_MS` of clock time for its `READY`.
//! Each case is one fixture project in `CARGO_TARGET_TMPDIR`, run against the real
//! binary and the real `node`. The limit is shortened through the lab budgets
//! (`lab::LAB_BUDGETS`), never through the production code:
//!
//! * an entry that spins, one that sleeps forever, and one blocked on a pipe that
//!   never answers are each refused when the limit passes, and the sentence names
//!   the setting (denied);
//! * an entry that is ready after 2.5 s, inside a 4 s limit, is accepted (allowed).

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::time::Duration;

use blastit_testkit::scratch::Scratch;

/// The Node boots, the lab budgets and the Nodes under test.
#[path = "common/node_boot.rs"]
mod node_boot;
/// The loopback ports every boot here takes.
#[path = "common/ports.rs"]
#[allow(dead_code)]
mod ports;
/// The HTTP reader the Node boot answers through.
#[path = "common/views.rs"]
#[allow(dead_code)]
mod views;

use node_boot::{Boot, dev_refusal_no_reload, lab, node_env, nodes_under_test};

/// The limit the denied cases set through the lab budgets: short, so each refusal
/// takes seconds.
const LIMIT_MS: u64 = 1_500;

/// The limit the healthy case sets, and how long its entry waits on the clock before
/// it exports: it burns no CPU while it waits, and it is ready inside the limit.
const HEALTHY_LIMIT_MS: u64 = 4_000;
const DELAY_MS: u64 = 2_500;

/// The most a refused `dev` run may take before it is killed.
const WITHIN: Duration = Duration::from_secs(20);

const BLASTFILE: &str = "entrypoint node \"handler.mjs\"\n\nview page GET \"/*\" {}\n";

const SPIN: &str = "for (;;) {}\nexport const handler = (req, res) => res.end('ok');\n";

const SLEEP: &str = "await new Promise((resolve) => setTimeout(resolve, 600000));\n\
                     export const handler = (req, res) => res.end('ok');\n";

/// A read from a pipe that never answers: the entry blocks in `readFileSync` on a
/// FIFO nobody writes, burning no CPU. The view's `View` filter refuses `listen`,
/// so a socket the view serves itself is not available for this case.
const HANG: &str = "import fs from 'node:fs';\n\
                    fs.readFileSync(new URL('./never-answers.fifo', import.meta.url));\n\
                    export const handler = (req, res) => res.end('ok');\n";

fn delayed() -> String {
    format!(
        "await new Promise((resolve) => setTimeout(resolve, {DELAY_MS}));\n\
         export const handler = (req, res) => res.end('ok');\n"
    )
}

/// One fixture project under `CARGO_TARGET_TMPDIR`: removed when the case passes,
/// kept with its files when it panics.
struct Project {
    dir: PathBuf,
    _scratch: Scratch,
}

fn project(name: &str, entry: &str) -> Project {
    let scratch = Scratch::private(
        std::path::Path::new(env!("CARGO_TARGET_TMPDIR")),
        "e2e-node-probe",
        name,
    );
    let dir = scratch.path().to_path_buf();
    fs::write(dir.join("Blastfile"), BLASTFILE).expect("write the Blastfile");
    fs::write(dir.join("handler.mjs"), entry).expect("write the entry");
    Project {
        dir,
        _scratch: scratch,
    }
}

/// The first Node under test, which every case boots.
fn node() -> PathBuf {
    nodes_under_test().remove(0).path
}

/// Stdout and stderr as one text: a refusal is written to whichever stream its path
/// takes, so a case reads both.
fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// `blastit dev` on `project` under the shortened limit, run until it refuses.
fn refused(project: &Project) -> Output {
    let limit = LIMIT_MS.to_string();
    let budgets = lab::Forwarded::from_pairs(&[(lab::PROBE_TIMEOUT_MS, limit.as_str())]);
    let env = node_env(&node(), &[]);
    dev_refusal_no_reload(&project.dir, &budgets, &env, WITHIN)
}

/// The refusal says the clock limit ended the probe, and names the setting.
fn assert_clock_refusal(output: &Output, label: &str) {
    let text = text(output);
    assert_eq!(output.status.code(), Some(1), "{label}: {text}");
    assert!(text.contains("Node entry"), "{label}: {text}");
    assert!(
        text.contains(&format!(
            "the Node app did not finish loading within {LIMIT_MS} ms"
        )),
        "{label}: the clock limit ended the probe: {text}"
    );
    assert!(
        text.contains("BLASTIT_PROBE_TIMEOUT_MS"),
        "{label}: the sentence names the setting: {text}"
    );
}

#[test]
fn a_probe_that_spins_is_refused_by_the_clock_limit() {
    let project = project("spin", SPIN);
    assert_clock_refusal(&refused(&project), "spin");
}

#[test]
fn a_probe_that_sleeps_forever_is_refused_by_the_clock_limit() {
    let project = project("sleep", SLEEP);
    assert_clock_refusal(&refused(&project), "sleep");
}

#[test]
fn a_probe_blocked_on_a_pipe_that_never_answers_is_refused_by_the_clock_limit() {
    let project = project("hang", HANG);
    let fifo = project.dir.join("never-answers.fifo");
    let made = Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .expect("run mkfifo");
    assert!(made.success(), "mkfifo {}", fifo.display());
    assert_clock_refusal(&refused(&project), "hang");
}

#[test]
fn a_healthy_entry_ready_inside_the_limit_is_accepted() {
    let project = project("delayed", &delayed());
    let limit = HEALTHY_LIMIT_MS.to_string();
    let budgets = lab::Forwarded::from_pairs(&[(lab::PROBE_TIMEOUT_MS, limit.as_str())]);
    let env = node_env(&node(), &[]);
    let boot = Boot::start_budgeted(&project.dir, "probe-delayed", &budgets, &env, "/");
    let reply = boot.get("/");
    assert_eq!(reply.status, 200, "{}", boot.log());
    assert_eq!(reply.body, "ok", "{}", boot.log());
    assert!(
        !boot.log().contains("did not finish loading"),
        "no probe limit tripped on an entry that was ready in time: {}",
        boot.log()
    );
}
