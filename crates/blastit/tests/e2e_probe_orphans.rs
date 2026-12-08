#![allow(clippy::unwrap_used, clippy::expect_used)]
// The Node probe under test is the Node view's; a build without the feature has none.
#![cfg(feature = "node")]
//! A refused boot probe leaves nothing running (`#516`): every process the app
//! started in the trial boot dies with the probe, because the probe's child leads a
//! process group and the refusal kills the group before it reaps the leader.
//!
//! * `node_probe_timeout_kills_grandchild`: an entry that starts a `sleep` through
//!   `child_process`, records both pids, then never reports ready. The clock limit
//!   refuses the boot, and both the view and the `sleep` are gone afterwards.
//! * `a_detached_grandchild_is_killed_with_the_probe`: the same, with `detached`.
//! * `a_healthy_boot_is_unchanged_by_the_probe_group`: an accepted entry is served.
//!
//! Each case is one fixture project in `CARGO_TARGET_TMPDIR`, run against the real
//! binary and the real `node`, under the lab's shortened limit (`lab::LAB_BUDGETS`).

use std::fs;
use std::path::PathBuf;
use std::process::Output;
use std::time::{Duration, Instant};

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

/// The clock limit the grandchild case sets. Long enough that the entry has
/// written its pids before the probe gives up, even on a loaded host.
const LIMIT_MS: u64 = 4_000;

/// The most a refused `dev` run may take before it is killed.
const WITHIN: Duration = Duration::from_secs(30);

/// How long after the refusal a process may still be running before it counts
/// as a survivor: the group kill is synchronous, so this only absorbs scheduling.
const GONE_WITHIN: Duration = Duration::from_secs(2);

const BLASTFILE: &str = "entrypoint node \"handler.mjs\"\n\nview page GET \"/*\" {}\n";

/// Starts a `sleep` the view owns (same process group, no `setsid`), records the
/// view's pid and the `sleep`'s pid in `view.pid`, then never finishes loading.
const GRANDCHILD: &str = "import { spawn } from 'node:child_process';\n\
import fs from 'node:fs';\n\
const grandchild = spawn('/bin/sleep', ['600'], { stdio: 'ignore' });\n\
fs.writeFileSync(new URL('./view.pid', import.meta.url), `${process.pid} ${grandchild.pid}`);\n\
await new Promise((resolve) => setTimeout(resolve, 600000));\n\
export const handler = (req, res) => res.end('ok');\n";

/// The same as [`GRANDCHILD`], but the `sleep` detaches into its own session.
const DETACHED: &str = "import { spawn } from 'node:child_process';\n\
import fs from 'node:fs';\n\
const grandchild = spawn('/bin/sleep', ['600'], { stdio: 'ignore', detached: true });\n\
fs.writeFileSync(new URL('./view.pid', import.meta.url), `${process.pid} ${grandchild.pid}`);\n\
await new Promise((resolve) => setTimeout(resolve, 600000));\n\
export const handler = (req, res) => res.end('ok');\n";

/// One fixture project under `CARGO_TARGET_TMPDIR`: removed when the case passes,
/// kept with its files when it panics.
struct Project {
    dir: PathBuf,
    _scratch: Scratch,
}

fn project(name: &str, entry: &str) -> Project {
    let scratch = Scratch::private(
        std::path::Path::new(env!("CARGO_TARGET_TMPDIR")),
        "e2e-probe-orphans",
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

/// Stdout and stderr as one text.
fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// `blastit dev` on `project` under the shortened limit, run until it refuses.
fn refused(project: &Project, limit_ms: u64) -> Output {
    let limit = limit_ms.to_string();
    let budgets = lab::Forwarded::from_pairs(&[(lab::PROBE_TIMEOUT_MS, limit.as_str())]);
    let env = node_env(&node(), &[]);
    dev_refusal_no_reload(&project.dir, &budgets, &env, WITHIN)
}

/// The view's pid and the grandchild's, as the entry wrote them.
fn recorded_pids(project: &Project) -> (i32, i32) {
    let text = fs::read_to_string(project.dir.join("view.pid"))
        .unwrap_or_else(|err| panic!("the entry recorded no pids: {err}"));
    let mut parts = text.split_whitespace().map(|part| part.parse::<i32>());
    let view = parts
        .next()
        .and_then(Result::ok)
        .unwrap_or_else(|| panic!("no view pid in {text:?}"));
    let grandchild = parts
        .next()
        .and_then(Result::ok)
        .unwrap_or_else(|| panic!("no grandchild pid in {text:?}"));
    (view, grandchild)
}

/// Whether `pid` has ended: no `/proc` entry, or a zombie or dead state.
fn ended(pid: i32) -> bool {
    match fs::read_to_string(format!("/proc/{pid}/stat")) {
        Err(_) => true,
        Ok(stat) => stat
            .rsplit_once(')')
            .is_some_and(|(_, rest)| matches!(rest.trim_start().chars().next(), Some('Z' | 'X'))),
    }
}

/// Polls [`ended`] for up to `within`.
fn ended_within(pid: i32, within: Duration) -> bool {
    let deadline = Instant::now() + within;
    loop {
        if ended(pid) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Kills a process a case left running, so a failing run does not leak a `sleep`.
struct Leftover(i32);

impl Drop for Leftover {
    fn drop(&mut self) {
        if ended(self.0) {
            return;
        }
        if let Some(pid) = rustix::process::Pid::from_raw(self.0) {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
        }
    }
}

#[test]
fn node_probe_timeout_kills_grandchild() {
    let project = project("grandchild", GRANDCHILD);
    let output = refused(&project, LIMIT_MS);
    let text = text(&output);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(
        text.contains(&format!(
            "the Node app did not finish loading within {LIMIT_MS} ms"
        )),
        "the clock limit ended the probe: {text}"
    );
    assert!(
        text.contains("BLASTIT_PROBE_TIMEOUT_MS"),
        "the sentence names the setting: {text}"
    );
    let (view, grandchild) = recorded_pids(&project);
    let _leftover = Leftover(grandchild);
    assert!(
        ended_within(view, GONE_WITHIN),
        "the view (pid {view}) is still running after the refusal: {text}"
    );
    assert!(
        ended_within(grandchild, GONE_WITHIN),
        "the sleep (pid {grandchild}) that the view started outlived the refusal: {text}"
    );
}

/// A grandchild that asks to detach (`detached: true`, which is `setsid`) stays in the
/// probe's group: the `View` filter refuses `setsid`, so the group kill still reaches
/// it. No escape from the group exists in this build, which is why #519's "leaves its
/// group" case needs no code (`#516`).
#[test]
fn a_detached_grandchild_is_killed_with_the_probe() {
    let project = project("detached", DETACHED);
    let output = refused(&project, LIMIT_MS);
    let text = text(&output);
    assert_eq!(output.status.code(), Some(1), "{text}");
    let (view, grandchild) = recorded_pids(&project);
    let _leftover = Leftover(grandchild);
    assert!(ended_within(view, GONE_WITHIN), "the view: {text}");
    assert!(
        ended_within(grandchild, GONE_WITHIN),
        "the detached sleep (pid {grandchild}) outlived the refusal: {text}"
    );
}

/// The same start as [`GRANDCHILD`], then a throw while the entry loads: the view
/// fails on its own while the `sleep` it started is still running.
const THROWS: &str = "import { spawn } from 'node:child_process';\n\
import fs from 'node:fs';\n\
const grandchild = spawn('/bin/sleep', ['600'], { stdio: 'ignore' });\n\
fs.writeFileSync(new URL('./view.pid', import.meta.url), `${process.pid} ${grandchild.pid}`);\n\
throw new Error('entry failed at load: boom-516');\n\
export const handler = (req, res) => res.end('ok');\n";

/// A load failure with a live grandchild: the channel closes at once, so the refusal
/// reports the failed load at once (under `blastit dev` it names the error's class,
/// message and place, `#645`), the clock limit does not fire, and both the view and
/// the `sleep` are gone.
#[test]
fn a_probe_whose_entry_throws_with_a_live_grandchild_is_refused_at_once() {
    let project = project("throws", THROWS);
    let output = refused(&project, LIMIT_MS);
    let text = text(&output);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(
        text.contains(
            "the entry did not load: Error: entry failed at load: boom-516 (handler.mjs:5)"
        ),
        "the refusal names the failed load: {text}"
    );
    assert!(
        !text.contains("did not finish loading"),
        "the failure ended the probe, not the clock limit: {text}"
    );
    let (view, grandchild) = recorded_pids(&project);
    let _leftover = Leftover(grandchild);
    assert!(
        ended_within(view, GONE_WITHIN),
        "the view (pid {view}) is still running after the refusal: {text}"
    );
    assert!(
        ended_within(grandchild, GONE_WITHIN),
        "the sleep (pid {grandchild}) outlived the refusal: {text}"
    );
}

/// A healthy entry is accepted and served: the probe's group is torn down on
/// `READY`, and a served view keeps the pid-supervised shape it had before.
#[test]
fn a_healthy_boot_is_unchanged_by_the_probe_group() {
    const HEALTHY: &str = "export const handler = (req, res) => res.end('ok');\n";
    let project = project("healthy", HEALTHY);
    let env = node_env(&node(), &[]);
    let budgets = lab::Forwarded::from_pairs(&[(lab::PROBE_TIMEOUT_MS, "8000")]);
    let boot = Boot::start_budgeted(&project.dir, "probe-healthy", &budgets, &env, "/");
    let reply = boot.get("/");
    assert_eq!(reply.status, 200, "{}", boot.log());
    assert_eq!(reply.body, "ok", "{}", boot.log());
}
