#![allow(clippy::unwrap_used, clippy::expect_used)]
// The Node cases drive the `node` view and the PHP cases the `php` view; a build with neither
// has no runtime to break, so the file is an empty suite there.
#![cfg(any(feature = "node", feature = "php"))]
//! `TESTING_PLAN.md` §4 (`blastit dev`: live reload): a save that does not load must not
//! take down the view that was serving (#643). Python already keeps the last working app
//! on a broken save (#513, #537; `e2e_python_reload.rs`); a Node save is checked by a probe
//! view before any view restarts (`supervise/node_check.rs`).
//!
//! Node: each case is one tiny app whose `GET /ok` answers a fixed body, booted with reload
//! on (the default). The entry file is then saved broken, three ways: a syntax error, an
//! import of a missing module, and a top-level throw. Then:
//!
//! 1. `GET /ok` is `200` with the old body, and keeps answering `200`;
//! 2. exactly one `manifest.warning` says the save was refused;
//! 3. the broken file's secret marker never appears in any response body;
//! 4. a fix save is applied: the new body answers, and the first view was retired for the
//!    reload (`process.retired`, `reason` `reload`). Its exit is a planned one, never a crash:
//!    `info`, no `signal`, and a `reason` of `reload` when init saw the retire first (not
//!    killed as a crash, #649).
//!
//! PHP (`supervise/app_check.rs`, `blastit-view-php`'s `lint`): a save is compiled, never run,
//! before the views reload. A file that does not compile is one `manifest.warning` naming the
//! file and PHP's message; the reload goes on, and requests answer `500` until a save that
//! compiles. The check runs no application code, and a save that compiles but fails when it
//! runs is not warned (the documented limit): no view dies for it either.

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
#[cfg(feature = "node")]
#[path = "common/node_boot.rs"]
mod node_boot;
#[cfg(feature = "node")]
use node_boot::{Boot, lab, node_env, nodes_under_test, remove_tree, write_project};

/// The child-process helpers `boot.rs` drives.
#[cfg(feature = "php")]
#[path = "common/exec.rs"]
#[allow(dead_code)]
mod exec;

/// The boot facade every `blastit dev` launch of the PHP cases goes through.
#[cfg(feature = "php")]
#[path = "common/boot.rs"]
#[allow(dead_code)]
mod boot;
#[cfg(feature = "php")]
use boot::lab::Forwarded;
#[cfg(feature = "php")]
use boot::{BootCommand, Running};

/// The host's NTS `libphp` and shim, resolved without `blastit`.
#[cfg(feature = "php")]
#[path = "common/php_host.rs"]
mod php_host;

/// A temporary project root for the PHP cases.
#[cfg(feature = "php")]
#[path = "common/project.rs"]
mod project;
#[cfg(feature = "php")]
use ports::{boot_on_free_port, lost_the_port};
#[cfg(feature = "php")]
use project::Project;

/// The binary cargo built for this suite.
const BINARY: &str = env!("CARGO_BIN_EXE_blastit");

/// The body a working app answers with, and the body a fix save puts in its place.
const OLD: &str = "old-body-v1";
const NEW: &str = "new-body-v2";

/// How long a body may take to be answered, and a save to be noticed.
const BODY_WAIT: Duration = Duration::from_secs(60);
const NOTICE: Duration = Duration::from_secs(30);

/// How long a reload cycle runs after its notice before the view is read. Nothing is
/// requested during this wait: it only lets the cycle the notice started finish.
const SETTLE: Duration = Duration::from_secs(2);

/// One running `blastit dev`, whichever runtime serves it: what the scenarios read.
trait LiveBoot {
    /// The loopback port the boot serves on.
    fn port(&self) -> u16;
    /// Every event the boot has written on stdout so far, parsed.
    fn parsed_events(&self) -> Vec<Value>;
    /// Stdout and stderr, for a failure's message.
    fn transcript(&self) -> String;
}

#[cfg(feature = "node")]
impl LiveBoot for Boot {
    fn port(&self) -> u16 {
        self.port
    }

    fn parsed_events(&self) -> Vec<Value> {
        let text = fs::read_to_string(self.dir.join("stdout.txt")).unwrap_or_default();
        parse_events(text.lines())
    }

    fn transcript(&self) -> String {
        self.log()
    }
}

#[cfg(feature = "php")]
impl LiveBoot for Running {
    fn port(&self) -> u16 {
        self.port
    }

    fn parsed_events(&self) -> Vec<Value> {
        let lines = self.stdout_lines();
        parse_events(lines.iter().map(String::as_str))
    }

    fn transcript(&self) -> String {
        Running::transcript(self)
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

/// Whether `exit` is how a reload's retired view ends (#649): a planned exit, not a crash.
/// It is `info` and has no `signal`, so the `SIGKILL` the supervisor sends a retired view is
/// not reported as a crash: a view that left by itself shows status `0`, and one that was
/// killed shows no status at all. Its `reason`, when it has one, is `reload`. A view whose
/// channel the scheduler closed for the reload can leave by itself before init reads the
/// `RETIRE`; init then logs that exit with no reason, and the `process.retired` the test
/// awaited carries it.
fn ended_for_reload(exit: &Value) -> bool {
    let reason_ok = exit["reason"].is_null() || exit["reason"] == "reload";
    exit["level"] == "info"
        && exit["signal"].is_null()
        && (exit["status"] == 0 || exit["status"].is_null())
        && reason_ok
}

/// Polls the boot's events until `check` holds, for at most [`NOTICE`]. A miss panics
/// with the boot's transcript, so the failure names what the boot said instead.
fn await_events(boot: &impl LiveBoot, what: &str, check: impl Fn(&[Value]) -> bool) {
    await_events_within(boot, what, NOTICE, check);
}

/// [`await_events`] for at most `within`: a wait that spans two checks, one after the other,
/// needs more than [`NOTICE`].
fn await_events_within(
    boot: &impl LiveBoot,
    what: &str,
    within: Duration,
    check: impl Fn(&[Value]) -> bool,
) {
    let deadline = Instant::now() + within;
    while !check(&boot.parsed_events()) {
        assert!(
            Instant::now() < deadline,
            "{what} within {within:?}:\n{}",
            boot.transcript()
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// `GET path` on the boot, which must be answered at all.
fn get(boot: &impl LiveBoot, path: &str) -> Response {
    views::request(boot.port(), "GET", path).unwrap_or_else(|| {
        panic!(
            "no answer to GET {path} on 127.0.0.1:{}:\n{}",
            boot.port(),
            boot.transcript()
        )
    })
}

/// Polls `GET /ok` until it answers `200` with `body`, for at most [`BODY_WAIT`].
fn await_body(boot: &impl LiveBoot, body: &str) {
    let deadline = Instant::now() + BODY_WAIT;
    loop {
        if views::request(boot.port(), "GET", "/ok")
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
fn pid_of(boot: &impl LiveBoot) -> u32 {
    let reply = get(boot, "/pid");
    reply.body.trim().parse().unwrap_or_else(|err| {
        panic!(
            "GET /pid is not a pid ({err}): {:?}\n{}",
            reply.body,
            boot.transcript()
        )
    })
}

/// Fails if the response body carries the broken file's secret marker.
fn assert_no_secret(reply: &Response, marker: &str) {
    assert!(
        !reply.body.contains(marker),
        "the broken file's secret marker reached a response body: {:?}",
        reply.body
    );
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
#[cfg(feature = "node")]
const NODE_BLASTFILE: &str =
    "app \"broken\"\nentrypoint node \"server.mjs\"\n\nview site \"/*\" {}\n";

/// The entry file a Node case saves.
#[cfg(feature = "node")]
const NODE_ENTRY_FILE: &str = "server.mjs";

/// The working Node entry: `/pid` names the view, every other path answers `BODY`.
#[cfg(feature = "node")]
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
#[cfg(feature = "node")]
const NODE_SYNTAX: &str = r#"// MARKER
export default {
  fetch: async (req) => new Response('x' ,
};
"#;

/// An import of a module that is not there.
#[cfg(feature = "node")]
const NODE_MISSING: &str = r#"// MARKER
import { gone } from './no-such-module.mjs';
export default { fetch: async () => new Response('x') };
"#;

/// A throw while the entry loads.
#[cfg(feature = "node")]
const NODE_THROW: &str = r#"// MARKER
throw new Error('MARKER');
export default { fetch: async () => new Response('x') };
"#;

/// An entry that never finishes loading: its top level awaits a promise nothing resolves.
/// The timer keeps the event loop alive: without it Node 22 ends the process at once with
/// "unsettled top-level await" (exit 13), and only the clock limit can end a real hang.
#[cfg(feature = "node")]
const NODE_HANG: &str = r#"// MARKER
const keepAlive = setInterval(() => {}, 1000);
await new Promise(() => {});
export default { fetch: async () => new Response('x') };
"#;

/// The working Node entry, answering `body`.
#[cfg(feature = "node")]
fn node_entry(body: &str) -> String {
    NODE_ENTRY.replace("BODY", body)
}

/// The pids of every process whose command line runs the entry at `entry_suffix`: the
/// served view and any boot probe of it. A probe that was ended and reaped is not here.
#[cfg(feature = "node")]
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

/// The whole story for one broken Node save, on a boot that started with the working app at
/// `entry`. The assertions follow the story: the last working version keeps serving, the
/// refusal is single and secret-free, and a fix save is applied and retires the old view.
#[cfg(feature = "node")]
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
    let before = notices(&boot.parsed_events());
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
        named(&boot.parsed_events(), "manifest.warning"),
        1,
        "the broken save is refused by exactly one manifest.warning:\n{}",
        boot.transcript()
    );

    // A save that loads is applied: the new body answers, and the view that was serving
    // was retired for the reload.
    let after_broken = notices(&boot.parsed_events());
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

/// Runs one broken Node save (`broken`, whose `MARKER` is this case's secret) on every
/// Node under test, one boot at a time. Each boot is a fresh project of the working app.
#[cfg(feature = "node")]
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
#[cfg(feature = "node")]
#[test]
fn node_syntax_error_keeps_the_last_working_view_serving() {
    node_case("node-syntax", NODE_SYNTAX);
}

/// A Node save importing a missing module keeps the last working view serving.
#[cfg(feature = "node")]
#[test]
fn node_missing_module_keeps_the_last_working_view_serving() {
    node_case("node-missing", NODE_MISSING);
}

/// A Node save that throws at top level keeps the last working view serving.
#[cfg(feature = "node")]
#[test]
fn node_top_level_throw_keeps_the_last_working_view_serving() {
    node_case("node-throw", NODE_THROW);
}

/// A Node save whose entry never finishes loading is refused at the probe's limit: the
/// last working view keeps serving, one warning names the limit, and the probe is gone
/// (only the served view still runs the entry).
#[cfg(feature = "node")]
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
        // The limit also bounds the boot's own probe of the working entry, so it leaves room for
        // a loaded host: a 2 s limit refused a working entry under a load average of ~30.
        let budgets = lab::Forwarded::from_pairs(&[(lab::PROBE_TIMEOUT_MS, "20000")]);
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

        let events = boot.parsed_events();
        let warning = warnings(&events);
        assert!(
            warning.contains("did not finish loading within 20000 ms"),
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
#[cfg(feature = "node")]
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

        let events = boot.parsed_events();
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
#[cfg(feature = "node")]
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
        // It also bounds the boot's probe of the working entry, so it leaves room for a loaded host
        // (a 4 s limit refused a working entry under a load average of ~37).
        let budgets = lab::Forwarded::from_pairs(&[(lab::PROBE_TIMEOUT_MS, "20000")]);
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
        // Two checks run one after the other, each up to the 20 s limit: the held cycle waits for
        // the first verdict and then checks the disk again, so the wait spans both.
        await_events_within(
            &boot,
            "the held cycle is checked and refused",
            Duration::from_secs(90),
            |events| named(events, "manifest.warning") >= 2,
        );
        std::thread::sleep(SETTLE);

        let events = boot.parsed_events();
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

// ---------------------------------------------------------------------------
// PHP: the `php` view serves `index.php` through the embedded NTS `libphp`.
// ---------------------------------------------------------------------------

/// The Blastfile of the PHP cases: one view, the entry it serves.
#[cfg(feature = "php")]
const PHP_BLASTFILE: &str = "app \"broken\"\nentrypoint php \"index.php\"\n\nview site \"/*\" {}\n";

/// The Blastfile after a save that adds a `POST /api` view: the Blastfile a cycle applies.
#[cfg(feature = "php")]
const PHP_BLASTFILE_WITH_API: &str = "app \"broken\"\nentrypoint php \"index.php\"\n\nview api POST \"/api/*\" {}\nview site \"/*\" {}\n";

/// The entry file a PHP case saves.
#[cfg(feature = "php")]
const PHP_ENTRY_FILE: &str = "index.php";

/// The working PHP entry: `/pid` names the worker, `/slow` holds its request for a while (so a
/// drain has a request to wait for), and every other path answers `BODY`.
#[cfg(feature = "php")]
const PHP_ENTRY: &str = r#"<?php
$path = (string) ($_SERVER['PATH_INFO'] ?? '');
if (str_ends_with($path, '/pid')) {
    echo getmypid();
} elseif (str_ends_with($path, '/slow')) {
    sleep(3);
    echo 'SLOW';
} else {
    echo 'BODY';
}
"#;

/// A parse error, with the secret marker in a comment.
#[cfg(feature = "php")]
const PHP_PARSE: &str = "<?php\n// MARKER\necho 'x' ;;; echo (;\n";

/// A save that compiles and fails when it runs: a `require` of a file that is not there.
#[cfg(feature = "php")]
const PHP_REQUIRE: &str = "<?php\n// MARKER\nrequire __DIR__ . '/no-such-module.php';\necho 'x';\n";

/// A save that compiles and throws when it runs.
#[cfg(feature = "php")]
const PHP_THROW: &str = "<?php\n// MARKER\nthrow new RuntimeException('MARKER');\n";

/// The working PHP entry, answering `body`.
#[cfg(feature = "php")]
fn php_entry(body: &str) -> String {
    PHP_ENTRY.replace("BODY", body)
}

/// A save that compiles, and writes `marker` when its top level runs: the check must never
/// run it, so `marker` must not exist after the save is reloaded.
#[cfg(feature = "php")]
fn php_marker_entry(marker: &Path) -> String {
    format!(
        "<?php\nfile_put_contents('{}', 'ran');\necho 'BODY';\n",
        marker.display()
    )
}

/// How many warnings say an entry does not compile. Another `manifest.warning` the boot
/// prints (a scheduler notice that it retired a view which had already exited, for one) is
/// not this check's, and is not counted.
#[cfg(feature = "php")]
fn compile_warnings(events: &[Value]) -> usize {
    events
        .iter()
        .filter(|event| {
            event["event"] == "manifest.warning"
                && event["message"]
                    .as_str()
                    .is_some_and(|message| message.contains("does not compile"))
        })
        .count()
}

/// Whether the boot reloaded `route`: a `dev.reload` names it among the routes serving after it.
#[cfg(feature = "php")]
fn route_reloaded(events: &[Value], route: &str) -> bool {
    events.iter().any(|event| {
        event["event"] == "dev.reload"
            && event["routes"]
                .as_array()
                .is_some_and(|routes| routes.iter().any(|name| name.as_str() == Some(route)))
    })
}

/// Boots `project` on the host's NTS `libphp`, with the JSON event stream on stdout.
#[cfg(feature = "php")]
fn php_boot(project: &Path, host: &php_host::HostPhp) -> Running {
    let libphp = host.libphp.to_string_lossy().into_owned();
    let shim_dir = host
        .shim
        .parent()
        .expect("a shim directory")
        .to_string_lossy()
        .into_owned();
    boot_on_free_port(
        |port| {
            BootCommand::new(BINARY)
                .dir(project)
                .args(&["dev", "--port", &port.to_string()])
                .inherit(&["LD_LIBRARY_PATH", "HOME", "TMPDIR", "PATH"])
                .budgets(Forwarded::from_process_or_lab_default())
                .env("BLASTIT_MEM_HIGH_WATERMARK", "100")
                .env("BLASTIT_LIBPHP", &libphp)
                .env("BLASTIT_PHP_SHIM_DIR", &shim_dir)
                .env("BLASTIT_LOG_FORMAT", "json")
                .spawn(port)
        },
        |running: &Running| lost_the_port(&running.transcript()),
    )
}

/// The whole story of one PHP save that does not compile, on a boot of the working app at
/// `entry`: the save is warned exactly once and the views reload, requests answer `500` until
/// a save that compiles, and the fix is applied with one warning in all.
#[cfg(feature = "php")]
fn a_php_save_that_does_not_compile_is_warned_once_and_answers_500_until_the_fix(
    boot: &Running,
    entry: &Path,
    broken: &str,
    fixed: &str,
    marker: &str,
) {
    await_body(boot, OLD);
    let old_pid = pid_of(boot);
    let reloads = named(&boot.parsed_events(), "dev.reload");

    fs::write(entry, broken).expect("the broken save");
    await_events(boot, "the broken save is warned", |events| {
        compile_warnings(events) == 1
    });
    await_events(boot, "the views reload for the broken save", |events| {
        named(events, "dev.reload") > reloads
    });
    await_events(boot, "the old view is retired for the reload", |events| {
        retired_for_reload(events, old_pid)
    });
    await_events(boot, "the old view's exit is reported", |events| {
        exit_of(events, old_pid).is_some()
    });

    // The warning names the file and PHP's own error, once.
    let events = boot.parsed_events();
    assert_eq!(
        compile_warnings(&events),
        1,
        "the broken save is warned exactly once:\n{}",
        boot.transcript()
    );
    let warning = warnings(&events);
    assert!(
        warning.contains("\"index.php\"") && warning.contains("does not compile"),
        "the warning names the file and the refusal: {warning}"
    );
    assert!(
        warning.contains("syntax error") && warning.contains("on line 3"),
        "the warning carries PHP's own message and its line: {warning}"
    );
    assert!(
        warning.contains("until a save that compiles"),
        "the warning says what requests answer until the fix: {warning}"
    );
    let exit = exit_of(&events, old_pid).expect("the old view's exit");
    assert!(
        ended_for_reload(&exit),
        "the old view ended as a reload retires it, never as a crash: {exit}"
    );

    // Requests answer the compile error until a save that compiles.
    for _ in 0..3 {
        let reply = get(boot, "/ok");
        assert_eq!(
            reply.status,
            500,
            "GET /ok answers the compile error (500) until a save that compiles:\n{}",
            boot.transcript()
        );
        assert_no_secret(&reply, marker);
    }

    // The fix compiles: the new body answers, and it adds no warning.
    fs::write(entry, fixed).expect("the fix save");
    await_body(boot, NEW);
    assert_eq!(
        compile_warnings(&boot.parsed_events()),
        1,
        "the fix that compiles adds no warning:\n{}",
        boot.transcript()
    );
}

/// A PHP save that does not compile is warned once, the views still reload, and requests
/// answer `500` until a save that compiles.
#[cfg(feature = "php")]
#[test]
fn php_parse_error_is_warned_once_and_answers_500_until_a_save_that_compiles() {
    let _serial = serial();
    let host = php_host::require_host_php("php-parse");
    let tag = "php-parse";
    let marker = format!("SECRET-MARKER-{tag}");
    let project = Project::new(tag);
    project.write("Blastfile", PHP_BLASTFILE);
    let entry = project.write(PHP_ENTRY_FILE, php_entry(OLD));
    let boot = php_boot(&project.dir, &host);
    a_php_save_that_does_not_compile_is_warned_once_and_answers_500_until_the_fix(
        &boot,
        &entry,
        &PHP_PARSE.replace("MARKER", &marker),
        &php_entry(NEW),
        &marker,
    );
}

/// A PHP save is compiled, never run. The oracle is not vacuous: the compiling save is
/// reloaded with no warning and its top level does not run, and then, in the same boot, a
/// save that does not compile is warned exactly once, which shows the check answered.
#[cfg(feature = "php")]
#[test]
fn a_php_save_is_compiled_and_never_run() {
    let _serial = serial();
    let host = php_host::require_host_php("php-compile-only");
    let project = Project::new("php-compile-only");
    project.write("Blastfile", PHP_BLASTFILE);
    let entry = project.write(PHP_ENTRY_FILE, php_entry(OLD));
    let boot = php_boot(&project.dir, &host);
    await_body(&boot, OLD);
    let old_pid = pid_of(&boot);
    let marker = project.dir.join("ran.marker");

    let reloads = named(&boot.parsed_events(), "dev.reload");
    fs::write(&entry, php_marker_entry(&marker)).expect("the compiling save");
    await_events(&boot, "the compiling save is reloaded", |events| {
        named(events, "dev.reload") > reloads
    });
    await_events(&boot, "the old view is retired for the reload", |events| {
        retired_for_reload(events, old_pid)
    });
    assert_eq!(
        compile_warnings(&boot.parsed_events()),
        0,
        "a file that compiles is not warned:\n{}",
        boot.transcript()
    );
    assert!(
        !marker.exists(),
        "the save's compile check ran the entry's top level: the marker was written"
    );

    // Same boot: the check answers for a save that does not compile, and warns it once.
    fs::write(&entry, PHP_PARSE).expect("the broken save");
    await_events(&boot, "the broken save is warned", |events| {
        compile_warnings(events) == 1
    });
    std::thread::sleep(SETTLE);
    let events = boot.parsed_events();
    assert_eq!(
        named(&events, "reload.check"),
        2,
        "both saves were checked, and the broken one answered:\n{}",
        boot.transcript()
    );
    assert_eq!(
        compile_warnings(&events),
        1,
        "the broken save is warned exactly once:\n{}",
        boot.transcript()
    );
    assert!(
        !marker.exists(),
        "the broken save's check ran no application code: the marker was written"
    );
}

/// A PHP save that compiles and fails when it runs (a missing `require`, an uncaught throw)
/// is not warned: the documented limit of the compile check. The views still reload and the
/// old view ends as a reload retires it. The same boot then warns a save that does not
/// compile, once, which shows the check was live for the first save too.
#[cfg(feature = "php")]
#[test]
fn a_php_save_that_compiles_and_fails_when_it_runs_is_not_warned_and_no_view_dies() {
    let _serial = serial();
    let host = php_host::require_host_php("php-runtime");
    for (tag, broken) in [("php-require", PHP_REQUIRE), ("php-throw", PHP_THROW)] {
        let project = Project::new(tag);
        project.write("Blastfile", PHP_BLASTFILE);
        let entry = project.write(PHP_ENTRY_FILE, php_entry(OLD));
        let boot = php_boot(&project.dir, &host);
        await_body(&boot, OLD);
        let old_pid = pid_of(&boot);
        let marker = format!("SECRET-MARKER-{tag}");

        let reloads = named(&boot.parsed_events(), "dev.reload");
        fs::write(&entry, broken.replace("MARKER", &marker)).expect("the save");
        await_events(&boot, "the save is reloaded", |events| {
            named(events, "dev.reload") > reloads
        });
        await_events(&boot, "the old view is retired for the reload", |events| {
            retired_for_reload(events, old_pid)
        });
        await_events(&boot, "the old view's exit is reported", |events| {
            exit_of(events, old_pid).is_some()
        });
        let events = boot.parsed_events();
        assert_eq!(
            compile_warnings(&events),
            0,
            "a save that compiles is not warned, whatever it does when it runs ({tag}):\n{}",
            boot.transcript()
        );
        let exit = exit_of(&events, old_pid).expect("the old view's exit");
        assert!(
            ended_for_reload(&exit),
            "no view crashed for the save ({tag}): {exit}"
        );
        assert_no_secret(&get(&boot, "/ok"), &marker);

        // The same boot still checks: a save that does not compile is warned, once.
        fs::write(&entry, PHP_PARSE.replace("MARKER", &marker)).expect("the broken save");
        await_events(&boot, "the broken save is warned", |events| {
            compile_warnings(events) == 1
        });
        std::thread::sleep(SETTLE);
        assert_eq!(
            compile_warnings(&boot.parsed_events()),
            1,
            "the broken save is warned exactly once ({tag}):\n{}",
            boot.transcript()
        );
    }
}

/// A PHP save that does not compile, then a Blastfile save while its check runs: the Blastfile
/// cycle waits for the verdict and replays after it. The new Blastfile is applied (its `api`
/// route reloads and serves), and the one compile warning is the entry's.
#[cfg(feature = "php")]
#[test]
fn a_blastfile_save_during_a_php_compile_check_is_applied_with_one_warning() {
    let _serial = serial();
    let host = php_host::require_host_php("php-blastfile");
    let project = Project::new("php-blastfile");
    project.write("Blastfile", PHP_BLASTFILE);
    let entry = project.write(PHP_ENTRY_FILE, php_entry(OLD));
    let boot = php_boot(&project.dir, &host);
    await_body(&boot, OLD);

    // The entry save first: its check starts, and the Blastfile save lands while it runs.
    let checks = named(&boot.parsed_events(), "reload.check");
    fs::write(&entry, PHP_PARSE).expect("the broken save");
    await_events(&boot, "the entry's compile check starts", |events| {
        named(events, "reload.check") > checks
    });
    fs::write(project.dir.join("Blastfile"), PHP_BLASTFILE_WITH_API).expect("the Blastfile save");
    await_events(&boot, "the new Blastfile is applied", |events| {
        route_reloaded(events, "api")
    });
    let events = boot.parsed_events();
    assert_eq!(
        compile_warnings(&events),
        1,
        "the entry's compile error is the one warning:\n{}",
        boot.transcript()
    );
    assert!(
        warnings(&events).contains("\"index.php\""),
        "the warning names the entry: {}",
        warnings(&events)
    );

    // The fix: the entry answers, and the new Blastfile's view serves the same entry.
    fs::write(&entry, php_entry(NEW)).expect("the fix save");
    await_body(&boot, NEW);
    let api = views::request(boot.port, "POST", "/api/order").expect("POST /api/order is answered");
    assert_eq!(
        (api.status, api.body.as_str()),
        (200, NEW),
        "the new Blastfile's api view serves:\n{}",
        boot.transcript()
    );
    assert_eq!(
        compile_warnings(&boot.parsed_events()),
        1,
        "the fix that compiles adds no warning:\n{}",
        boot.transcript()
    );
}

/// A PHP save that does not compile, made while a Blastfile cycle drains: the cycle completes.
/// A request in flight keeps the old view busy, so the drain is still running when the broken
/// save lands; that request is answered, and the fix and the new Blastfile serve afterwards.
#[cfg(feature = "php")]
#[test]
fn a_php_save_during_a_draining_cycle_lets_the_cycle_complete() {
    let _serial = serial();
    let host = php_host::require_host_php("php-drain");
    let project = Project::new("php-drain");
    project.write("Blastfile", PHP_BLASTFILE);
    let entry = project.write(PHP_ENTRY_FILE, php_entry(OLD));
    let boot = php_boot(&project.dir, &host);
    await_body(&boot, OLD);

    let port = boot.port;
    let slow = std::thread::spawn(move || views::request(port, "GET", "/slow"));
    std::thread::sleep(Duration::from_millis(300));
    fs::write(project.dir.join("Blastfile"), PHP_BLASTFILE_WITH_API).expect("the Blastfile save");
    std::thread::sleep(Duration::from_millis(700));
    fs::write(&entry, PHP_PARSE).expect("the broken save, during the drain");

    let reply = slow
        .join()
        .expect("the slow request thread")
        .expect("the request in flight is answered");
    assert_eq!(
        (reply.status, reply.body.as_str()),
        (200, "SLOW"),
        "the request in flight is answered while its view drains:\n{}",
        boot.transcript()
    );

    // The cycle completes: the fix is applied, and the new Blastfile's view serves it.
    fs::write(&entry, php_entry(NEW)).expect("the fix save");
    await_body(&boot, NEW);
    let api = views::request(port, "POST", "/api/order").expect("POST /api/order is answered");
    assert_eq!(
        (api.status, api.body.as_str()),
        (200, NEW),
        "the cycle applied the new Blastfile:\n{}",
        boot.transcript()
    );
    assert!(
        compile_warnings(&boot.parsed_events()) <= 1,
        "no more than one compile warning for the broken save:\n{}",
        boot.transcript()
    );
}
