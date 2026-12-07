#![allow(clippy::unwrap_used, clippy::expect_used)]
// The Node cases drive the `node` view; a build without it has no runtime to break, so the
// file is an empty suite there.
#![cfg(feature = "node")]
//! `TESTING_PLAN.md` §4 (`blastit dev`: live reload): a save that does not load must not
//! take down the view that was serving (#643). Python already keeps the last working app
//! on a broken save (#513, #537; `e2e_python_reload.rs`); a Node save is checked by a probe
//! view before any view restarts (`supervise/node_check.rs`).
//!
//! Each case is one tiny app whose `GET /ok` answers a fixed body, booted with reload on
//! (the default). The entry file is then saved broken, three ways: a syntax error, an
//! import of a missing module, and a top-level throw. Then:
//!
//! 1. `GET /ok` is `200` with the old body, and keeps answering `200`;
//! 2. exactly one `manifest.warning` says the save was refused;
//! 3. the broken file's secret marker never appears in any response body;
//! 4. a fix save is applied: the new body answers, and the first view was retired for
//!    the reload (`process.retired`, `reason` `reload`). The exit kind of that view is
//!    asserted by the reload-exit-kind test of #649, not here.
//!
//! Further cases: an entry that never finishes loading is refused at the probe's limit
//! with no probe left behind; two quick broken saves each end in one refusal; and a
//! Blastfile save made while an entry check runs is replayed after it, with the old view
//! still serving.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::Value;

/// The HTTP client every request goes through.
#[path = "common/views.rs"]
#[allow(dead_code)]
mod views;
use views::Response;

/// The loopback ports every boot takes (the Node boots' own chooser reads it too).
#[path = "common/ports.rs"]
#[allow(dead_code)]
mod ports;

/// The Node boots and project copies.
#[path = "common/node_boot.rs"]
mod node_boot;
use node_boot::{Boot, lab, node_env, nodes_under_test, remove_tree, write_project};

/// The body a working app answers with, and the body a fix save puts in its place.
const OLD: &str = "old-body-v1";
const NEW: &str = "new-body-v2";

/// How long a body may take to be answered, and a save to be noticed.
const BODY_WAIT: Duration = Duration::from_secs(60);
const NOTICE: Duration = Duration::from_secs(30);

/// How long a reload cycle runs after its notice before the view is read. Nothing is
/// requested during this wait: it only lets the cycle the notice started finish.
const SETTLE: Duration = Duration::from_secs(2);

impl Boot {
    /// Every event the boot has written on stdout so far, parsed.
    fn events(&self) -> Vec<Value> {
        let text = fs::read_to_string(self.dir.join("stdout.txt")).unwrap_or_default();
        parse_events(text.lines())
    }

    /// Stdout and stderr, for a failure's message.
    fn transcript(&self) -> String {
        self.log()
    }
}

/// The JSON events among `lines`; a pretty line or a partial one is not an event.
fn parse_events<'a>(lines: impl Iterator<Item = &'a str>) -> Vec<Value> {
    lines
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// How many events announce a save: a reload the boot started, or a warning it printed.
fn notices(events: &[Value]) -> usize {
    events
        .iter()
        .filter(|event| {
            matches!(
                event["event"].as_str(),
                Some("dev.reload" | "manifest.warning")
            )
        })
        .count()
}

/// How many events are named `name`.
fn named(events: &[Value], name: &str) -> usize {
    events.iter().filter(|event| event["event"] == name).count()
}

/// The text of every `manifest.warning` the boot printed, one per line.
fn warnings(events: &[Value]) -> String {
    events
        .iter()
        .filter(|event| event["event"] == "manifest.warning")
        .filter_map(|event| event["message"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Whether `event` is about process `pid`.
fn is_pid(event: &Value, pid: u32) -> bool {
    event["pid"].as_u64() == Some(u64::from(pid))
}

/// Whether the boot retired process `pid` for a reload.
fn retired_for_reload(events: &[Value], pid: u32) -> bool {
    events.iter().any(|event| {
        event["event"] == "process.retired" && is_pid(event, pid) && event["reason"] == "reload"
    })
}

/// The `process.exited` event of process `pid`, once the boot has reaped it.
fn exit_of(events: &[Value], pid: u32) -> Option<Value> {
    events
        .iter()
        .find(|event| event["event"] == "process.exited" && is_pid(event, pid))
        .cloned()
}

/// Polls the boot's events until `check` holds, for at most [`NOTICE`]. A miss panics
/// with the boot's transcript, so the failure names what the boot said instead.
fn await_events(boot: &Boot, what: &str, check: impl Fn(&[Value]) -> bool) {
    let deadline = Instant::now() + NOTICE;
    while !check(&boot.events()) {
        assert!(
            Instant::now() < deadline,
            "{what} within {NOTICE:?}:\n{}",
            boot.transcript()
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// `GET path` on the boot, which must be answered at all.
fn get(boot: &Boot, path: &str) -> Response {
    views::request(boot.port, "GET", path).unwrap_or_else(|| {
        panic!(
            "no answer to GET {path} on 127.0.0.1:{}:\n{}",
            boot.port,
            boot.transcript()
        )
    })
}

/// Polls `GET /ok` until it answers `200` with `body`, for at most [`BODY_WAIT`].
fn await_body(boot: &Boot, body: &str) {
    let deadline = Instant::now() + BODY_WAIT;
    loop {
        if views::request(boot.port, "GET", "/ok")
            .is_some_and(|reply| reply.status == 200 && reply.body == body)
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "GET /ok never answered 200 with {body:?} within {BODY_WAIT:?}:\n{}",
            boot.transcript()
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// The pid of the view, which the working app reports on `GET /pid`.
fn pid_of(boot: &Boot) -> u32 {
    let reply = get(boot, "/pid");
    reply.body.trim().parse().unwrap_or_else(|err| {
        panic!(
            "GET /pid is not a pid ({err}): {:?}\n{}",
            reply.body,
            boot.transcript()
        )
    })
}

/// The pids of every process whose command line runs the entry at `entry_suffix`: the
/// served view and any boot probe of it. A probe that was ended and reaped is not here.
fn entry_processes(entry_suffix: &str) -> Vec<u32> {
    let mut pids: Vec<u32> = fs::read_dir("/proc")
        .expect("read /proc")
        .filter_map(|dirent| dirent.ok()?.file_name().to_str()?.parse::<u32>().ok())
        .filter(|pid| {
            fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|bytes| {
                bytes.split(|byte| *byte == 0).any(|arg| {
                    arg.starts_with(b"--entry=") && arg.ends_with(entry_suffix.as_bytes())
                })
            })
        })
        .collect();
    pids.sort_unstable();
    pids
}

/// Fails if the response body carries the broken file's secret marker.
fn assert_no_secret(reply: &Response, marker: &str) {
    assert!(
        !reply.body.contains(marker),
        "the broken file's secret marker reached a response body: {:?}",
        reply.body
    );
}

/// The whole story for one broken save, on a boot that started with the working app at
/// `entry`. The assertions follow the story: the last working version keeps serving, the
/// refusal is single and secret-free, and a fix save is applied and retires the old view.
fn a_broken_save_keeps_the_last_working_view_serving(
    boot: &Boot,
    entry: &Path,
    broken: &str,
    fixed: &str,
    marker: &str,
) {
    await_body(boot, OLD);
    let old_pid = pid_of(boot);

    // The broken save is noticed by a reload or a warning; the cycle it started then
    // finishes before the view is read.
    let before = notices(&boot.events());
    fs::write(entry, broken).expect("the broken save");
    await_events(boot, "the broken save is noticed", |events| {
        notices(events) > before
    });
    std::thread::sleep(SETTLE);

    // The last working version still answers, and keeps answering.
    let first = get(boot, "/ok");
    assert_eq!(
        (first.status, first.body.as_str()),
        (200, OLD),
        "GET /ok is 200 with the old body after the broken save:\n{}",
        boot.transcript()
    );
    assert_no_secret(&first, marker);
    for _ in 0..3 {
        let reply = get(boot, "/ok");
        assert_eq!(
            (reply.status, reply.body.as_str()),
            (200, OLD),
            "GET /ok stays 200 with the old body across requests:\n{}",
            boot.transcript()
        );
        assert_no_secret(&reply, marker);
    }

    // One warning says the save was refused.
    assert_eq!(
        named(&boot.events(), "manifest.warning"),
        1,
        "the broken save is refused by exactly one manifest.warning:\n{}",
        boot.transcript()
    );

    // A save that loads is applied: the new body answers, and the view that was serving
    // was retired for the reload.
    let after_broken = notices(&boot.events());
    fs::write(entry, fixed).expect("the fix save");
    await_events(boot, "the fix save is noticed", |events| {
        notices(events) > after_broken
    });
    await_body(boot, NEW);
    await_events(boot, "the old view is retired for the reload", |events| {
        retired_for_reload(events, old_pid)
    });
    await_events(boot, "the old view's exit is reported", |events| {
        exit_of(events, old_pid).is_some()
    });
}

/// Serialises the boots of this file: each case reads its own boot's notices, and a second
/// boot running beside it only slows them. A poisoned lock is still a lock.
fn serial() -> MutexGuard<'static, ()> {
    static SERIAL: Mutex<()> = Mutex::new(());
    SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

// ---------------------------------------------------------------------------
// Node: the `node` view serves `server.mjs`.
// ---------------------------------------------------------------------------

/// The Blastfile of the Node cases: one view, the entry it serves.
const NODE_BLASTFILE: &str =
    "app \"broken\"\nentrypoint node \"server.mjs\"\n\nview site \"/*\" {}\n";

/// The entry file a Node case saves.
const NODE_ENTRY_FILE: &str = "server.mjs";

/// The working Node entry: `/pid` names the view, every other path answers `BODY`.
const NODE_ENTRY: &str = r#"export default {
  fetch: async (req) => {
    const path = new URL(req.url, 'http://fixture.invalid').pathname;
    if (path === '/pid') {
      return new Response(String(process.pid));
    }
    return new Response('BODY', { headers: { 'content-type': 'text/plain' } });
  },
};
"#;

/// A syntax error, with the secret marker in a comment.
const NODE_SYNTAX: &str = r#"// MARKER
export default {
  fetch: async (req) => new Response('x' ,
};
"#;

/// An import of a module that is not there.
const NODE_MISSING: &str = r#"// MARKER
import { gone } from './no-such-module.mjs';
export default { fetch: async () => new Response('x') };
"#;

/// A throw while the entry loads.
const NODE_THROW: &str = r#"// MARKER
throw new Error('MARKER');
export default { fetch: async () => new Response('x') };
"#;

/// An entry that never finishes loading: its top level awaits a promise nothing resolves.
/// The timer keeps the event loop alive: without it Node 22 ends the process at once with
/// "unsettled top-level await" (exit 13), and only the clock limit can end a real hang.
const NODE_HANG: &str = r#"// MARKER
const keepAlive = setInterval(() => {}, 1000);
await new Promise(() => {});
export default { fetch: async () => new Response('x') };
"#;

/// The working Node entry, answering `body`.
fn node_entry(body: &str) -> String {
    NODE_ENTRY.replace("BODY", body)
}

/// Runs one broken Node save (`broken`, whose `MARKER` is this case's secret) on every
/// Node under test, one boot at a time. Each boot is a fresh project of the working app.
fn node_case(tag: &str, broken: &str) {
    let _serial = serial();
    let marker = format!("SECRET-MARKER-{tag}");
    let broken = broken.replace("MARKER", &marker);
    for node in nodes_under_test() {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join("broken-save")
            .join(format!("{tag}-{}", node.version));
        remove_tree(&dir);
        let old = node_entry(OLD);
        write_project(&dir, NODE_BLASTFILE, &[(NODE_ENTRY_FILE, old.as_str())]);
        let env = node_env(&node.path, &[]);
        let boot = Boot::start_with(&dir, &format!("{tag}-{}", node.version), &env, &[], "/ok");
        a_broken_save_keeps_the_last_working_view_serving(
            &boot,
            &dir.join(NODE_ENTRY_FILE),
            &broken,
            &node_entry(NEW),
            &marker,
        );
    }
}

/// A Node save with a syntax error keeps the last working view serving.
#[test]
fn node_syntax_error_keeps_the_last_working_view_serving() {
    node_case("node-syntax", NODE_SYNTAX);
}

/// A Node save importing a missing module keeps the last working view serving.
#[test]
fn node_missing_module_keeps_the_last_working_view_serving() {
    node_case("node-missing", NODE_MISSING);
}

/// A Node save that throws at top level keeps the last working view serving.
#[test]
fn node_top_level_throw_keeps_the_last_working_view_serving() {
    node_case("node-throw", NODE_THROW);
}

/// A Node save whose entry never finishes loading is refused at the probe's limit: the
/// last working view keeps serving, one warning names the limit, and the probe is gone
/// (only the served view still runs the entry).
#[test]
fn a_node_save_that_never_finishes_loading_is_refused_and_its_probe_is_gone() {
    let _serial = serial();
    for node in nodes_under_test() {
        let tag = format!("node-hang-{}", node.version);
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join("broken-save")
            .join(&tag);
        remove_tree(&dir);
        write_project(
            &dir,
            NODE_BLASTFILE,
            &[(NODE_ENTRY_FILE, node_entry(OLD).as_str())],
        );
        let env = node_env(&node.path, &[]);
        let budgets = lab::Forwarded::from_pairs(&[(lab::PROBE_TIMEOUT_MS, "2000")]);
        let boot = Boot::start_budgeted(&dir, &tag, &budgets, &env, "/ok");
        await_body(&boot, OLD);
        let old_pid = pid_of(&boot);

        let marker = format!("SECRET-MARKER-{tag}");
        let entry_suffix = format!("/{tag}/{NODE_ENTRY_FILE}");
        fs::write(
            dir.join(NODE_ENTRY_FILE),
            NODE_HANG.replace("MARKER", &marker),
        )
        .expect("the hanging save");
        await_events(&boot, "the hanging save is refused", |events| {
            named(events, "manifest.warning") == 1
        });

        let events = boot.events();
        let warning = warnings(&events);
        assert!(
            warning.contains("did not finish loading within 2000 ms"),
            "the refusal names the probe's limit:\n{warning}\n{}",
            boot.transcript()
        );
        assert!(
            !warning.contains(&marker),
            "the warning carries no secret: {warning}"
        );
        assert!(
            !retired_for_reload(&events, old_pid),
            "the old view was retired for a save that did not load:\n{}",
            boot.transcript()
        );
        let reply = get(&boot, "/ok");
        assert_eq!(
            (reply.status, reply.body.as_str()),
            (200, OLD),
            "GET /ok is 200 with the old body after the refused save:\n{}",
            boot.transcript()
        );
        assert_eq!(
            entry_processes(&entry_suffix),
            vec![old_pid],
            "the probe was ended and reaped: only the served view runs the entry:\n{}",
            boot.transcript()
        );
    }
}

/// Two broken Node saves made back to back: the old view keeps serving, the view is never
/// retired, and each check the saves start ends in exactly one refusal.
#[test]
fn two_quick_broken_node_saves_keep_the_last_working_view_with_one_outcome_per_check() {
    let _serial = serial();
    for node in nodes_under_test() {
        let tag = format!("node-twice-{}", node.version);
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join("broken-save")
            .join(&tag);
        remove_tree(&dir);
        write_project(
            &dir,
            NODE_BLASTFILE,
            &[(NODE_ENTRY_FILE, node_entry(OLD).as_str())],
        );
        let env = node_env(&node.path, &[]);
        let boot = Boot::start_with(&dir, &tag, &env, &[], "/ok");
        await_body(&boot, OLD);
        let old_pid = pid_of(&boot);

        let marker = format!("SECRET-MARKER-{tag}");
        let entry = dir.join(NODE_ENTRY_FILE);
        fs::write(&entry, NODE_SYNTAX.replace("MARKER", &marker)).expect("the first broken save");
        fs::write(&entry, NODE_MISSING.replace("MARKER", &marker)).expect("the second broken save");
        await_events(&boot, "the broken saves are refused", |events| {
            named(events, "manifest.warning") >= 1
        });
        std::thread::sleep(SETTLE);

        let events = boot.events();
        let checks = named(&events, "reload.check");
        let refusals = named(&events, "manifest.warning");
        assert!(checks >= 1, "a check ran:\n{}", boot.transcript());
        assert_eq!(
            checks,
            refusals,
            "every check the saves started ends in exactly one refusal:\n{}",
            boot.transcript()
        );
        assert!(
            !retired_for_reload(&events, old_pid),
            "the old view was retired for a save that did not load:\n{}",
            boot.transcript()
        );
        let reply = get(&boot, "/ok");
        assert_eq!(
            (reply.status, reply.body.as_str()),
            (200, OLD),
            "GET /ok is 200 with the old body after the refused saves:\n{}",
            boot.transcript()
        );
        assert_no_secret(&reply, &marker);
        assert!(
            !warnings(&events).contains(&marker),
            "no warning carries the secret:\n{}",
            boot.transcript()
        );
        assert_eq!(
            entry_processes(&format!("/{tag}/{NODE_ENTRY_FILE}")),
            vec![old_pid],
            "no probe is left behind:\n{}",
            boot.transcript()
        );
    }
}

/// A Node entry save and a Blastfile save in the same window: the Blastfile save asks for a
/// cycle while the entry's check runs. The cycle waits for that verdict and then replays
/// through its own check of the disk, so the last working view keeps serving while the
/// entry is broken, no probe is left over, and a fix save is applied.
#[test]
fn a_blastfile_save_during_a_node_check_is_replayed_and_the_last_working_view_serves() {
    let _serial = serial();
    for node in nodes_under_test() {
        let tag = format!("node-cycle-{}", node.version);
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join("broken-save")
            .join(&tag);
        remove_tree(&dir);
        write_project(
            &dir,
            NODE_BLASTFILE,
            &[(NODE_ENTRY_FILE, node_entry(OLD).as_str())],
        );
        let env = node_env(&node.path, &[]);
        // A long enough limit that the Blastfile save lands while the entry check still runs.
        let budgets = lab::Forwarded::from_pairs(&[(lab::PROBE_TIMEOUT_MS, "4000")]);
        let boot = Boot::start_budgeted(&dir, &tag, &budgets, &env, "/ok");
        await_body(&boot, OLD);
        let old_pid = pid_of(&boot);

        let marker = format!("SECRET-MARKER-{tag}");
        let entry_suffix = format!("/{tag}/{NODE_ENTRY_FILE}");
        fs::write(
            dir.join(NODE_ENTRY_FILE),
            NODE_HANG.replace("MARKER", &marker),
        )
        .expect("the hanging save");
        await_events(&boot, "the entry save's check starts", |events| {
            named(events, "reload.check") >= 1
        });
        fs::write(dir.join("Blastfile"), NODE_BLASTFILE).expect("the Blastfile save");
        await_events(&boot, "the held cycle is checked and refused", |events| {
            named(events, "manifest.warning") >= 2
        });
        std::thread::sleep(SETTLE);

        let events = boot.events();
        let checks = named(&events, "reload.check");
        let refusals = named(&events, "manifest.warning");
        assert_eq!(
            checks,
            refusals,
            "every check ends in exactly one refusal:\n{}",
            boot.transcript()
        );
        assert!(
            !retired_for_reload(&events, old_pid),
            "the old view was retired for a save that did not load:\n{}",
            boot.transcript()
        );
        let reply = get(&boot, "/ok");
        assert_eq!(
            (reply.status, reply.body.as_str()),
            (200, OLD),
            "GET /ok is 200 with the old body while the entry is broken:\n{}",
            boot.transcript()
        );
        assert_no_secret(&reply, &marker);
        assert_eq!(
            entry_processes(&entry_suffix),
            vec![old_pid],
            "no probe is left behind:\n{}",
            boot.transcript()
        );

        fs::write(dir.join(NODE_ENTRY_FILE), node_entry(NEW)).expect("the fix save");
        await_body(&boot, NEW);
    }
}
