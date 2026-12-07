#![allow(clippy::unwrap_used, clippy::expect_used)]
// The Node cases drive the `node` view and the PHP cases the `php` view; a build with
// neither has no runtime to break, so the file is an empty suite there.
#![cfg(any(feature = "node", feature = "php"))]
//! `TESTING_PLAN.md` §4 (`blastit dev`: live reload): a save that does not load must not
//! take down the view that was serving (#643). Python already keeps the last working app
//! on a broken save (#513, #537; `e2e_python_reload.rs`). Node and PHP do not yet.
//!
//! Each case is one tiny app whose `GET /ok` answers a fixed body, booted with reload on
//! (the default). The entry file is then saved broken, three ways per runtime: a syntax
//! error, an import of a missing module (`require` for PHP), and a top-level throw. Then:
//!
//! 1. `GET /ok` is `200` with the old body, and keeps answering `200`;
//! 2. exactly one `manifest.warning` says the save was refused;
//! 3. the broken file's secret marker never appears in any response body;
//! 4. a fix save is applied: the new body answers, and the first view was retired for
//!    the reload (`process.retired`, `reason` `reload`), not killed with `SIGKILL`.
//!
//! Red before the fix: the broken save retires the working view before the new file is
//! checked, so `GET /ok` is `502 view_died` on Node and `500 bailed` on PHP until the fix.

use std::fs;
use std::path::Path;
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
use node_boot::{Boot, node_env, nodes_under_test, remove_tree, write_project};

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

/// One running `blastit dev`, whichever runtime serves it: what the scenario reads.
trait LiveBoot {
    /// The loopback port the boot serves on.
    fn port(&self) -> u16;
    /// Every event the boot has written on stdout so far, parsed.
    fn events(&self) -> Vec<Value>;
    /// Stdout and stderr, for a failure's message.
    fn transcript(&self) -> String;
}

#[cfg(feature = "node")]
impl LiveBoot for Boot {
    fn port(&self) -> u16 {
        self.port
    }

    fn events(&self) -> Vec<Value> {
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

    fn events(&self) -> Vec<Value> {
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
fn await_events<B: LiveBoot>(boot: &B, what: &str, check: impl Fn(&[Value]) -> bool) {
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
fn get<B: LiveBoot>(boot: &B, path: &str) -> Response {
    views::request(boot.port(), "GET", path).unwrap_or_else(|| {
        panic!(
            "no answer to GET {path} on 127.0.0.1:{}:\n{}",
            boot.port(),
            boot.transcript()
        )
    })
}

/// Polls `GET /ok` until it answers `200` with `body`, for at most [`BODY_WAIT`].
fn await_body<B: LiveBoot>(boot: &B, body: &str) {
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
fn pid_of<B: LiveBoot>(boot: &B) -> u32 {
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

/// The whole story for one broken save, on a boot that started with the working app at
/// `entry`. The assertions follow the story: the last working version keeps serving, the
/// refusal is single and secret-free, and a fix save is applied and retires the old view.
fn a_broken_save_keeps_the_last_working_view_serving<B: LiveBoot>(
    boot: &B,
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
    // was retired for the reload, then exited on its own rather than by `SIGKILL`.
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
    let exit = exit_of(&boot.events(), old_pid).expect("the old view's exit");
    assert_ne!(
        exit.get("signal").and_then(Value::as_i64),
        Some(9),
        "the old view was SIGKILLed, not retired for the reload:\n{}",
        boot.transcript()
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

/// The working Node entry, answering `body`.
#[cfg(feature = "node")]
fn node_entry(body: &str) -> String {
    NODE_ENTRY.replace("BODY", body)
}

/// Runs one broken Node save (`broken`, whose `MARKER` is this case's secret) on every
/// Node under test, one boot at a time. Each boot is a fresh project of the working app.
#[cfg(feature = "node")]
fn node_case(tag: &str, broken: &str) {
    let _serial = serial();
    let marker = format!("SECRET-MARKER-{tag}");
    let broken = broken.replace("MARKER", &marker);
    for node in nodes_under_test() {
        let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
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

// ---------------------------------------------------------------------------
// PHP: the `php` view serves `index.php` through the embedded NTS `libphp`.
// ---------------------------------------------------------------------------

/// The Blastfile of the PHP cases: one view, the entry it serves.
#[cfg(feature = "php")]
const PHP_BLASTFILE: &str = "app \"broken\"\nentrypoint php \"index.php\"\n\nview site \"/*\" {}\n";

/// The entry file a PHP case saves.
#[cfg(feature = "php")]
const PHP_ENTRY_FILE: &str = "index.php";

/// The working PHP entry: `/pid` names the worker, every other path answers `BODY`.
#[cfg(feature = "php")]
const PHP_ENTRY: &str = r#"<?php
if (str_ends_with((string) ($_SERVER['PATH_INFO'] ?? ''), '/pid')) {
    echo getmypid();
} else {
    echo 'BODY';
}
"#;

/// A parse error, with the secret marker in a comment.
#[cfg(feature = "php")]
const PHP_PARSE: &str = r#"<?php
// MARKER
echo 'x' ;;; echo (;
"#;

/// A `require` of a file that is not there.
#[cfg(feature = "php")]
const PHP_REQUIRE: &str = r#"<?php
// MARKER
require __DIR__ . '/no-such-module.php';
echo 'x';
"#;

/// An uncaught throw at top level.
#[cfg(feature = "php")]
const PHP_THROW: &str = r#"<?php
// MARKER
throw new RuntimeException('MARKER');
"#;

/// The working PHP entry, answering `body`.
#[cfg(feature = "php")]
fn php_entry(body: &str) -> String {
    PHP_ENTRY.replace("BODY", body)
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

/// Runs one broken PHP save (`broken`, whose `MARKER` is this case's secret) on a boot of
/// the working app in a fresh project.
#[cfg(feature = "php")]
fn php_case(tag: &str, broken: &str) {
    let _serial = serial();
    let host = php_host::require_host_php(tag);
    let marker = format!("SECRET-MARKER-{tag}");
    let broken = broken.replace("MARKER", &marker);
    let project = Project::new(tag);
    project.write("Blastfile", PHP_BLASTFILE);
    let entry = project.write(PHP_ENTRY_FILE, php_entry(OLD));
    let boot = php_boot(&project.dir, &host);
    a_broken_save_keeps_the_last_working_view_serving(
        &boot,
        &entry,
        &broken,
        &php_entry(NEW),
        &marker,
    );
}

/// A PHP save with a parse error keeps the last working view serving.
#[cfg(feature = "php")]
#[test]
fn php_parse_error_keeps_the_last_working_view_serving() {
    php_case("php-parse", PHP_PARSE);
}

/// A PHP save that `require`s a missing file keeps the last working view serving.
#[cfg(feature = "php")]
#[test]
fn php_missing_require_keeps_the_last_working_view_serving() {
    php_case("php-require", PHP_REQUIRE);
}

/// A PHP save that throws at top level keeps the last working view serving.
#[cfg(feature = "php")]
#[test]
fn php_top_level_throw_keeps_the_last_working_view_serving() {
    php_case("php-throw", PHP_THROW);
}
