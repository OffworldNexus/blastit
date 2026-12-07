#![allow(clippy::unwrap_used, clippy::expect_used)]
// A Node view is a Vite app or a Node handler, and only a build with the `node` view has one.
#![cfg(feature = "node")]
//! Story: `TESTING_PLAN.md` §4 (Local Development), "An app that cannot start does not hang
//! the browser" (line 43). This leg covers its slow-start half: a start that is still making
//! progress is served once it answers, not `504`ed at the request timeout. The never-ready
//! half (the `503` within the request timeout) is not covered here.
//!
//! In a `blastit dev` boot that has a Node view, a dispatched request may take up to
//! `BLASTIT_PROBE_TIMEOUT_MS` instead of `BLASTIT_REQUEST_TIMEOUT`, so a slow first answer
//! waits for the one load limit and is not `504`ed at the request timeout.
//!
//! A Vite 8 page's first module request can be legitimately slow: the dependency optimizer
//! runs in the first request that needs it, on a cold `node_modules/.vite` or a loaded host.
//! The scheduler's deadline for a dispatched request is `BLASTIT_REQUEST_TIMEOUT` from dispatch,
//! so a slow first answer became a `504` and a page that stayed blank. The dispatch
//! deadline of such a boot is raised to that same load limit.
//!
//! The leg makes that case small and real: the project's Vite config holds the first request
//! to `/src/main.js` for six seconds (a deliberately slow first dependency answer), and the
//! boot runs with `BLASTIT_REQUEST_TIMEOUT=2s`, far below that wait, and a load limit well
//! above it. On each Node under test the leg asserts:
//!
//! * the first `GET /src/main.js` is `200` JavaScript after at least five seconds, not a
//!   `504`, and the boot's log records no `timeout` outcome for it;
//! * a second `GET` of the same module is `200` and fast, since the slow step happened once.

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

/// The Node boots and project copies (shared with `e2e_node_vite.rs`).
#[path = "common/node_boot.rs"]
mod node_boot;
/// The loopback ports every boot here takes.
#[path = "common/ports.rs"]
mod ports;
/// The HTTP reader the boot's answers are parsed by.
#[path = "common/views.rs"]
#[allow(dead_code)]
mod views;

use node_boot::{Boot, Leg, Served, for_each_leg};
use views::Response;

/// The Blastfile the leg writes: one view and no entry, so Vite answers every request.
const BLASTFILE: &str = "view site \"/*\" {\n}\n";
/// The module whose first answer is held. It is the entry the page loads.
const SLOW_MODULE: &str = "/src/main.js";
/// How long the first answer to [`SLOW_MODULE`] waits, in the project's Vite config.
const HOLD_MS: u64 = 6000;
/// The request deadline the leg boots with: far below the hold, so a deadline of this length
/// answers `504` before the module does.
const SHORT_REQUEST_TIMEOUT: &str = "2s";
/// The load limit the leg boots with: well above the hold, so the first answer lands within it.
const LOAD_LIMIT_MS: &str = "60000";

/// The Vite config the leg writes into its copy: a plugin that holds the first request to
/// [`SLOW_MODULE`] for [`HOLD_MS`], through a middleware added before Vite's own.
fn slow_first_module_config() -> String {
    format!(
        r#"export default {{
  plugins: [{{
    name: 'slow-first-module',
    configureServer(server) {{
      let delayed = false
      server.middlewares.use((req, res, next) => {{
        if (!delayed && req.url && req.url.startsWith('{SLOW_MODULE}')) {{
          delayed = true
          setTimeout(next, {HOLD_MS})
          return
        }}
        next()
      }})
    }},
  }}],
}}
"#
    )
}

/// Puts the vanilla scaffold, its Blastfile and the slow Vite config into a leg's project
/// before each boot.
fn restore(project: &Path) {
    let app = "vite-vanilla";
    node_boot::copy_tree(&Path::new(node_boot::APPS).join(app), project);
    fs::write(project.join("Blastfile"), BLASTFILE).expect("the Blastfile");
    fs::write(project.join("vite.config.js"), slow_first_module_config()).expect("the Vite config");
}

/// Asserts the `Content-Type` of `reply` is JavaScript.
fn assert_javascript(reply: &Response, line: &str) {
    let got = reply.header("content-type").unwrap_or("");
    assert!(
        got.starts_with("text/javascript") || got.starts_with("application/javascript"),
        "{line}: {SLOW_MODULE} is served as JavaScript, got {got:?} (status {})",
        reply.status
    );
}

/// A Vite module that takes longer than the request timeout to answer is still answered
/// (`200`), because a dev boot waits for its view up to the load limit, not the request
/// timeout.
#[test]
fn a_slow_first_module_answer_waits_for_the_load_limit_not_the_request_timeout() {
    let leg = Leg {
        app: "vite-vanilla",
        test: "dev-patience",
        served: Served::FromSource,
        env: &[
            ("BLASTIT_REQUEST_TIMEOUT", SHORT_REQUEST_TIMEOUT),
            ("BLASTIT_PROBE_TIMEOUT_MS", LOAD_LIMIT_MS),
        ],
        serve: None,
    };
    for_each_leg(&leg, restore, slow_first_answer);
}

/// The leg's assertions against one boot: the held first answer, its log line, and a second
/// answer that is fast.
fn slow_first_answer(boot: &Boot, line: &str) {
    let started = Instant::now();
    let first = boot.get(SLOW_MODULE);
    let waited = started.elapsed();
    assert_eq!(
        first.status,
        200,
        "{line}: the first GET {SLOW_MODULE} answered {} after {waited:?}, not 200:\n{}",
        first.status,
        boot.log()
    );
    assert!(
        waited >= Duration::from_secs(5),
        "{line}: the first answer came back in {waited:?}, before the {HOLD_MS} ms hold ended:\n{}",
        boot.log()
    );
    assert_javascript(&first, line);

    // The request event is logged when the answer is final; wait for it before reading the
    // outcome, so an absent `timeout` means the answer was judged a success.
    let log = boot.await_log(
        &format!("\"path\":\"{SLOW_MODULE}\""),
        Duration::from_secs(10),
        line,
    );
    assert!(
        !log.contains("\"outcome\":\"timeout\""),
        "{line}: the first {SLOW_MODULE} was judged a timeout:\n{log}"
    );

    let again = Instant::now();
    let second = boot.get(SLOW_MODULE);
    let second_took = again.elapsed();
    assert_eq!(
        second.status,
        200,
        "{line}: the second GET {SLOW_MODULE} answered {}:\n{}",
        second.status,
        boot.log()
    );
    assert!(
        second_took < Duration::from_secs(3),
        "{line}: the second GET {SLOW_MODULE} took {second_took:?}; only the first answer is held"
    );
}
