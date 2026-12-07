#![allow(clippy::unwrap_used, clippy::expect_used)]
// Blastit's own boot refusals are `init.refused` events, not app output (#650). Needs a Node
// view, so the legs run on the Node the suite under test uses.
#![cfg(feature = "node")]
//! A refusal blastit makes about its own boot is not something the app printed, so the event
//! stream must not say it did. Three refusals, through the real `blastit dev`:
//!
//! * **A** a port another process holds: `binding <addr>: Address in use`, `os_error` `98`;
//! * **B** an `entrypoint node` file that is not there: the sentence names the file,
//!   `os_error` `2`;
//! * **C** the same missing file under Vite, which never reads the entry and so reported
//!   nothing before.
//!
//! Each refusal is one `init.refused` event on `component: "init"` at `error`, with the OS
//! error as data, and the boot exits `1`. The human format prints the same refusal as one
//! `pretty` line, without the `app.output` label. On a terminal the refusal prints as prose
//! (`refuse_text`); these pipes exercise the event form, and the human legs read its `pretty`
//! line. Leg B overlaps `e2e_node_refusals.rs`, which checks the same sentence with a different
//! oracle (raw text, not the event). The valid-app legs live in the Node suites.

use std::fs;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use blastit_testkit::scratch::Scratch;
use serde_json::Value;

/// The Node boots and project copies (shared with the other Node suites).
#[path = "common/node_boot.rs"]
mod node_boot;
/// The loopback ports every boot here takes.
#[path = "common/ports.rs"]
mod ports;
/// The HTTP reader the shared Node boots answer through.
#[path = "common/views.rs"]
#[allow(dead_code)]
mod views;

use node_boot::{BINARY, node_env, nodes_under_test};
use ports::{free_port, hold_busy};

/// The Blastfile's one entry: a valid handler, so the only refusal left is the port.
const HANDLER: &str = "export function handler(req, res) { res.end('ok'); }\n";
/// The `node_modules/vite/package.json` a Vite boot needs installed (no more of Vite).
const VITE_PACKAGE: &str = "{\"name\":\"vite\",\"version\":\"7.0.0\"}\n";
/// The bound on a refused boot's run: a refusal exits at once, so this only stops a boot that
/// serves from running on (and fails the case with what it wrote).
const REFUSAL_BOUND: Duration = Duration::from_secs(60);
/// The same bound for a Vite boot that is not refused, which must not wait a minute to say so.
const VITE_BOUND: Duration = Duration::from_secs(30);
/// Every boot sets the memory watermark, so the host's own load cannot refuse it first.
const WATERMARK: (&str, &str) = ("BLASTIT_MEM_HIGH_WATERMARK", "100");

/// A fresh project under the scratch directory: the Blastfile and its files.
fn project(test: &str, blastfile: &str, files: &[(&str, &str)]) -> Scratch {
    let scratch = Scratch::shared(
        Path::new(env!("CARGO_TARGET_TMPDIR")),
        "e2e-init-refusals",
        test,
    );
    blastit_testkit::fs::create_dirs(scratch.path()).expect("the project directory");
    fs::write(scratch.path().join("Blastfile"), blastfile).expect("the Blastfile");
    for (name, text) in files {
        let path = scratch.path().join(name);
        blastit_testkit::fs::create_dirs(path.parent().expect("a parent directory"))
            .expect("a project directory");
        fs::write(&path, text).expect("a project file");
    }
    scratch
}

/// `blastit dev --port <port>` on `project`, bounded by `within`: its output once it exits.
fn dev(project: &Path, port: u16, env: &[(&str, String)], within: Duration) -> Output {
    let mut command = Command::new(BINARY);
    command
        .arg("dev")
        .arg("--port")
        .arg(port.to_string())
        .current_dir(project)
        .env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("HOME", std::env::var_os("HOME").unwrap_or_default())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (name, value) in env {
        command.env(name, value);
    }
    let mut child = command.spawn().expect("spawn blastit dev");
    blastit_testkit::child::output(&mut child, within)
}

/// Every stdout event of a run, in order.
fn events(output: &Output) -> Vec<Value> {
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// The one `init.refused` event a refused boot printed: exit `1`, `component` `init`, `level`
/// `error`. Nothing else is asserted about it here.
fn init_refusal(output: &Output, label: &str) -> Value {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(1),
        "{label}: a refused boot exits 1\n--- stdout\n{stdout}\n--- stderr\n{stderr}"
    );
    let refusals: Vec<Value> = events(output)
        .into_iter()
        .filter(|event| event["event"] == "init.refused")
        .collect();
    assert_eq!(
        refusals.len(),
        1,
        "{label}: exactly one `init.refused` event\n--- stdout\n{stdout}"
    );
    let refusal = refusals.into_iter().next().expect("one refusal");
    assert_eq!(refusal["component"], "init", "{label}: {refusal}");
    assert_eq!(refusal["level"], "error", "{label}: {refusal}");
    refusal
}

/// No `app.output` event of the run carries `needle`: the app did not print the refusal.
fn no_app_output_says(output: &Output, label: &str, needle: &str) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let leaked: Vec<Value> = events(output)
        .into_iter()
        .filter(|event| event["event"] == "app.output")
        .filter(|event| {
            event["line"]
                .as_str()
                .is_some_and(|line| line.contains(needle))
        })
        .collect();
    assert!(
        leaked.is_empty(),
        "{label}: the refusal is labelled `app.output`: {leaked:?}\n--- stdout\n{stdout}"
    );
}

/// The human format (`pretty`) prints the refusal as exactly one `ERROR init.refused` line,
/// and that line contains each of `needles` and ends with `ends_with`. The whole run must not
/// label anything `app.output`.
fn human_line_is_not_app_output(output: &Output, label: &str, needles: &[&str], ends_with: &str) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(1),
        "{label}: a refused boot exits 1\n{stdout}"
    );
    let lines: Vec<&str> = stdout
        .lines()
        .filter(|line| line.contains("ERROR") && line.contains("init.refused"))
        .collect();
    assert_eq!(
        lines.len(),
        1,
        "{label}: exactly one `ERROR init.refused` line:\n{stdout}"
    );
    let line = lines[0];
    for needle in needles {
        assert!(
            line.contains(needle),
            "{label}: the human line contains {needle:?}: {line}"
        );
    }
    assert!(
        line.trim_end().ends_with(ends_with),
        "{label}: the human line ends with {ends_with:?}: {line}"
    );
    assert!(
        !stdout.contains("app.output"),
        "{label}: the human line is labelled `app.output`:\n{stdout}"
    );
}

/// A port another process holds: `binding <addr>: Address in use`, `os_error` 98, and the
/// same refusal in the human format without the `app.output` label.
#[test]
fn a_port_in_use_is_an_init_refusal_with_the_os_error_as_data() {
    let node = nodes_under_test().remove(0);
    let scratch = project(
        "port-in-use",
        "app \"port\"\n\nentrypoint node \"handler.mjs\"\n\nview site \"/*\" {}\n",
        &[("handler.mjs", HANDLER)],
    );
    let port = hold_busy();
    let json = node_env(&node.path, &[WATERMARK, ("BLASTIT_LOG_FORMAT", "json")]);
    let output = dev(scratch.path(), port, &json, REFUSAL_BOUND);

    let refusal = init_refusal(&output, "port in use (json)");
    let message = refusal["message"].as_str().unwrap_or_default();
    assert!(
        message.contains(&format!("binding 127.0.0.1:{port}")),
        "the refusal names the port: {refusal}"
    );
    assert_eq!(
        refusal["os_error"],
        serde_json::json!(libc::EADDRINUSE),
        "the OS error is data on the event: {refusal}"
    );
    no_app_output_says(&output, "port in use (json)", "Address");

    // musl's `strerror` spells the same errno `Address in use` (see `ports::lost_the_port`).
    let text = if cfg!(target_env = "musl") {
        "Address in use"
    } else {
        "Address already in use"
    };
    let pretty = node_env(&node.path, &[WATERMARK, ("BLASTIT_LOG_FORMAT", "pretty")]);
    let human = dev(scratch.path(), port, &pretty, REFUSAL_BOUND);
    human_line_is_not_app_output(
        &human,
        "port in use (pretty)",
        &["ERROR init.refused", &format!("binding 127.0.0.1:{port}: ")],
        &format!("{text} (os error {})", libc::EADDRINUSE),
    );
}

/// A Blastfile naming an `entrypoint node` file that is not there: the refusal names the file,
/// carries `os_error` 2, and is not app output.
#[test]
fn a_missing_node_entry_is_an_init_refusal_naming_the_file() {
    let node = nodes_under_test().remove(0);
    let scratch = project(
        "missing-entry",
        "app \"missing\"\n\nentrypoint node \"nope.mjs\"\n\nview site \"/*\" {}\n",
        &[],
    );
    let json = node_env(&node.path, &[WATERMARK, ("BLASTIT_LOG_FORMAT", "json")]);
    let output = dev(scratch.path(), free_port(), &json, REFUSAL_BOUND);

    let refusal = init_refusal(&output, "missing entry (json)");
    let message = refusal["message"].as_str().unwrap_or_default();
    assert!(message.contains("nope.mjs"), "{refusal}");
    assert_eq!(
        refusal["os_error"],
        serde_json::json!(libc::ENOENT),
        "the OS error is data on the event: {refusal}"
    );
    no_app_output_says(&output, "missing entry (json)", "nope.mjs");

    let pretty = node_env(&node.path, &[WATERMARK, ("BLASTIT_LOG_FORMAT", "pretty")]);
    let human = dev(scratch.path(), free_port(), &pretty, REFUSAL_BOUND);
    human_line_is_not_app_output(
        &human,
        "missing entry (pretty)",
        &["ERROR init.refused", "entrypoint node \"nope.mjs\": entry "],
        "No such file or directory (os error 2)",
    );
}

/// The same missing file under Vite: Vite never reads the entry, so before this change the boot
/// served and said nothing. It is refused by name, as an init refusal, before anything listens.
#[test]
fn a_missing_node_entry_under_vite_is_an_init_refusal_naming_the_file() {
    let node = nodes_under_test().remove(0);
    let scratch = project(
        "vite-missing-entry",
        "app \"vite\"\n\nentrypoint node \"nope.mjs\"\n\nview site \"/*\" {}\n",
        &[
            ("node_modules/vite/package.json", VITE_PACKAGE),
            ("index.html", "<p>vite</p>\n"),
        ],
    );
    let json = node_env(&node.path, &[WATERMARK, ("BLASTIT_LOG_FORMAT", "json")]);
    let output = dev(scratch.path(), free_port(), &json, VITE_BOUND);

    let refusal = init_refusal(&output, "missing entry under vite (json)");
    let message = refusal["message"].as_str().unwrap_or_default();
    assert!(message.contains("nope.mjs"), "{refusal}");
    assert_eq!(
        refusal["os_error"],
        serde_json::json!(libc::ENOENT),
        "the OS error is data on the event: {refusal}"
    );
    no_app_output_says(&output, "missing entry under vite (json)", "nope.mjs");
}
