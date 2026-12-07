#![allow(clippy::unwrap_used, clippy::expect_used)]
// A Node view is a Vite app or a Node handler, and only a build with the `node` view has one.
#![cfg(feature = "node")]
//! Story: `TESTING_PLAN.md` §4 (Local Development), "One command to develop" (line 38): the
//! app works under `blastit dev` alone, with every page and route as before. No story names a
//! wait for a busy view, so this leg extends that one to a second request that arrives while
//! the app is working: it is served once the view frees, not refused by the queue. The
//! never-ready bound of line 43 is a different case.
//!
//! A `blastit dev` boot with a Node view queues a request for a view that is ready but busy
//! (at its worker cap) for the one load limit (`BLASTIT_PROBE_TIMEOUT_MS`), not for
//! `BLASTIT_QUEUE_TIMEOUT`. Before that, a queued request answered `503 queue timeout` at the
//! queue timeout while the view still worked.
//!
//! The leg makes that case small and real: a Node handler holds its only worker (one view
//! process, `BLASTIT_VIEW_MAX_WORKERS=1`) for five seconds on `/slow`. A second request, to
//! `/fast`, is sent while it is held, so it is queued behind it. The boot runs with a
//! `BLASTIT_QUEUE_TIMEOUT` of one second, far below the hold, and a load limit well above it.
//! On each Node under test the leg asserts:
//!
//! * the held `/slow` is `200`, and the queued `/fast` is `200` with its own body, not a
//!   `503` at the one-second queue timeout;
//! * the queued `/fast` waited past the queue timeout, and the boot's log records no
//!   `queue_timeout` outcome for it.

use std::fs;
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant};

/// The Node boots and project copies (shared with `e2e_node_dev.rs`).
#[path = "common/node_boot.rs"]
mod node_boot;
/// The loopback ports every boot here takes.
#[path = "common/ports.rs"]
#[allow(dead_code)]
mod ports;
/// The HTTP reader the boot's answers are parsed by.
#[path = "common/views.rs"]
#[allow(dead_code)]
mod views;

use node_boot::{Boot, BootSpec, nodes_under_test};

/// The Blastfile the leg writes: one Node view that answers every path.
const BLASTFILE: &str = "app \"site\"\n\nentrypoint node \"handler.mjs\"\n\nview site \"/*\" {}\n";
/// The path whose answer holds the view's only worker.
const SLOW_PATH: &str = "/slow";
/// The path queued behind it.
const QUEUED_PATH: &str = "/fast";
/// The queue timeout the boot runs with: far below the hold, so the queued request outlives it.
const QUEUE_TIMEOUT: Duration = Duration::from_secs(1);
/// The load limit the boot runs with: well above the hold, so the queued request is served
/// within it.
const LOAD_LIMIT_MS: &str = "60000";

/// Puts the Blastfile and the handler into the leg's project.
fn write_project(project: &Path) {
    blastit_testkit::fs::create_dirs(project).expect("the project directory");
    fs::write(project.join("Blastfile"), BLASTFILE).expect("the Blastfile");
    fs::write(project.join("handler.mjs"), node_boot::BUSY_HANDLER).expect("the handler");
}

/// A held request and a queued request, both against the one busy Node view.
#[test]
fn a_queued_request_for_a_busy_node_view_waits_for_it_not_for_the_queue_timeout() {
    let project = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("node-dev-queue-wait");
    write_project(&project);
    let spec = BootSpec {
        tag: "queue-wait",
        env: &[
            ("BLASTIT_QUEUE_TIMEOUT", "1s"),
            ("BLASTIT_VIEW_MAX_WORKERS", "1"),
            ("BLASTIT_PROBE_TIMEOUT_MS", LOAD_LIMIT_MS),
        ],
        args: &[],
        ready: "/",
    };
    Boot::on_each_node(
        &nodes_under_test(),
        &project,
        &spec,
        |_| {},
        |boot, node| queued_request_waits(boot, &node.version),
    );
}

/// The leg's assertions against one boot: the held request, the queued request, and the log.
fn queued_request_waits(boot: &Boot, line: &str) {
    let (slow, fast, waited) = std::thread::scope(|scope| {
        let held = scope.spawn(|| boot.get(SLOW_PATH));
        // The held request reaches the view before the queued one is sent, so the queued one
        // waits behind it rather than racing it for the worker.
        sleep(Duration::from_millis(500));
        let sent = Instant::now();
        let queued = boot.get(QUEUED_PATH);
        let waited = sent.elapsed();
        (
            held.join().expect("the held request thread"),
            queued,
            waited,
        )
    });

    assert_eq!(
        slow.status,
        200,
        "{line}: the request the view holds answers 200:\n{}",
        boot.log()
    );
    assert_eq!(
        fast.status,
        200,
        "{line}: the queued {QUEUED_PATH} is answered once the busy view frees, not refused at \
         the {QUEUE_TIMEOUT:?} queue timeout: {}\n{}",
        fast.body,
        boot.log()
    );
    assert_eq!(
        fast.body, "fast",
        "{line}: the queued request is served by the view"
    );
    assert!(
        waited > QUEUE_TIMEOUT,
        "{line}: the queued request was answered in {waited:?}, inside the queue timeout, so it \
         never waited for the busy view:\n{}",
        boot.log()
    );

    let log = boot.await_log(
        &format!("\"path\":\"{QUEUED_PATH}\""),
        Duration::from_secs(10),
        line,
    );
    assert!(
        !log.contains("\"outcome\":\"queue_timeout\""),
        "{line}: the queued {QUEUED_PATH} was judged a queue timeout:\n{log}"
    );
}
