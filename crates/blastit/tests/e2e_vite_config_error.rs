#![allow(clippy::unwrap_used, clippy::expect_used)]
// The Vite dev server is the view's, and the view is the `node` feature's.
#![cfg(feature = "node")]
//! A Vite app whose `vite.config` has a syntax error, under `blastit dev` on the real binary and
//! the real Node and Vite (#648).
//!
//! The rule these cases pin: a config that Vite cannot load is reported with the first error
//! Vite gives, carried in the event stream: the config file's name, the line, and the message,
//! bounded in size (each `app.output` event is at most 2 KiB), not only the summary's first line.
//! The view stays down for the request that found it (`5xx` while the file is broken), is retried
//! by the next request, and serves `200` once the config is fixed. Each request starts the view
//! again, so there is no timer, backoff or hold in these cases, and no bound on how often the view
//! starts is asserted.
//!
//! The app is the official `vite-vanilla` scaffold, installed from its own lock, with no
//! `vite.config` of its own; the case writes a broken one, on line 2, then the fixed one.
//! The Blastfile is the scaffolds' own: one view and no entry, so Vite answers every request.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::thread::sleep;
use std::time::{Duration, Instant};

/// The Node boots, the scaffold copies and the `npm` installs (shared with `e2e_node_vite.rs`).
#[path = "common/node_boot.rs"]
mod node_boot;
/// The loopback ports the boots take.
#[path = "common/ports.rs"]
#[allow(dead_code)]
mod ports;
/// The HTTP reader the boot answers through.
#[path = "common/views.rs"]
#[allow(dead_code)]
mod views;

use node_boot::{Boot, READ, Served, node_env, nodes_under_test, prepared_served};

/// The official Vite scaffold the case runs (`e2e/apps/node/vite-vanilla`).
const APP: &str = "vite-vanilla";
/// The Blastfile the scaffold legs write: one view and no entry.
const BLASTFILE: &str = "view site \"/*\" {\n}\n";
/// The config a developer saved: `const port = ;` on line 2 is a syntax error.
const BROKEN_CONFIG: &str = "import { defineConfig } from 'vite';\n\
const port = ;\n\
export default defineConfig({ server: { port } });\n";
/// The config once the error is fixed.
const FIXED_CONFIG: &str = "import { defineConfig } from 'vite';\n\
export default defineConfig({});\n";
/// The bound on one `app.output` event, in bytes of its JSON line (#648).
const EVENT_BOUND: usize = 2048;
/// The bound on the refusal's own `line`, in characters, `blastit view: ` included: one line of
/// 1024 characters (#648).
const LINE_BOUND: usize = 1024;
/// The start of the refusal's line, as `fatal` writes it.
const REFUSAL_PREFIX: &str = "blastit view: vite did not start: ";
/// How long one step of the case may wait: a view start, which installs nothing, is quick, but
/// a cold Vite on a loaded host is not.
const WITHIN: Duration = Duration::from_secs(60);

/// The config file's location on line 2, as Vite and esbuild name it.
const LOCATION: &str = "vite.config.js:2:";

/// Whether the refusal names the config's line and carries a message after the position: at
/// least four letters within the 160 characters that follow the location, on its line or the
/// next (the wording of the message is Vite's, not pinned here).
fn located_message(text: &str) -> bool {
    text.match_indices(LOCATION).any(|(at, _)| {
        text[at + LOCATION.len()..]
            .chars()
            .take(160)
            .filter(|c| c.is_alphabetic())
            .count()
            >= 4
    })
}

/// The JSON `app.output` events of `log`, as `(the event's line, its byte length)`. A boot's
/// log holds the `--- stdout` headers too, which do not parse and are skipped.
fn app_output_events(log: &str) -> Vec<(String, usize)> {
    log.lines()
        .filter_map(|raw| {
            let event = serde_json::from_str::<serde_json::Value>(raw).ok()?;
            (event["event"] == "app.output").then(|| {
                (
                    event["line"].as_str().unwrap_or_default().to_owned(),
                    raw.len(),
                )
            })
        })
        .collect()
}

/// Writes `config` as the app's `vite.config.js`, mode `0644` (the pins refuse a writable entry).
fn write_config(project: &Path, config: &str) {
    let path = project.join("vite.config.js");
    fs::write(&path, config).expect("the vite.config.js fixture");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("the config mode");
}

/// A `vite.config` with a syntax error: the refusal names the file, its line and the message in
/// bounded events, the view is retried on the next request (still `5xx`), and fixing the config
/// serves `200` (#648).
#[test]
fn a_vite_config_with_a_syntax_error_is_reported_with_its_line_and_message_in_bounded_events() {
    let node = nodes_under_test().remove(0);
    let project = prepared_served(Served::FromSource, APP, "vite-config-error", &node);
    fs::write(project.join("Blastfile"), BLASTFILE).expect("the Blastfile");
    fs::set_permissions(project.join("Blastfile"), fs::Permissions::from_mode(0o644))
        .expect("the Blastfile mode");
    write_config(&project, BROKEN_CONFIG);

    let env = node_env(&node.path, &[]);
    let (boot, first) =
        Boot::start_first(&project, "vite-config-error", &env, &["--no-reload"], "/");
    assert!(
        first.status >= 500,
        "a broken config answers the first request with a 5xx, not {}:\n{}",
        first.status,
        boot.log()
    );

    let log = boot.await_log("\"event\":\"request\"", WITHIN, &node.version);
    let events = app_output_events(&log);
    assert!(
        events.iter().any(|(line, _)| located_message(line)),
        "the refusal names {LOCATION} and its message in the event stream:\n{log}"
    );
    for (line, bytes) in &events {
        assert!(
            *bytes <= EVENT_BOUND,
            "an app.output event is {bytes} bytes, over {EVENT_BOUND}: {line:?}\n{log}"
        );
        if line.starts_with(REFUSAL_PREFIX) {
            let chars = line.chars().count();
            assert!(
                chars <= LINE_BOUND,
                "the refusal line is {chars} characters, over {LINE_BOUND}: {line:?}\n{log}"
            );
        }
    }

    let again = boot.get("/");
    assert!(
        again.status >= 500,
        "the next request retries the view, which still fails while the config is broken: {}\n{}",
        again.status,
        boot.log()
    );

    write_config(&project, FIXED_CONFIG);
    let deadline = Instant::now() + WITHIN;
    loop {
        if boot
            .try_get("/", READ)
            .is_some_and(|reply| reply.status == 200)
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "fixing vite.config never served 200:\n{}",
            boot.log()
        );
        sleep(Duration::from_millis(200));
    }
}
