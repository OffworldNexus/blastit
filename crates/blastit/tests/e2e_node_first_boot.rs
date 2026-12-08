#![allow(clippy::unwrap_used, clippy::expect_used)]
// The boot under test is the Node view's; a build without the feature has no Node view to boot.
#![cfg(feature = "node")]
//! `blastit dev` on a Node entry that fails on its first boot, through the real
//! binary and the real `node`: a syntax error, a missing package and a top-level
//! throw are each refused before `ready`, and the refusal says what failed.
//!
//! The refusal names the error's class and the first line of the application's own
//! message, plus the file and line when the error has a location (`blastit dev` only:
//! the developer's own code).
//! It is read back from stdout's `app.output` events, since `BLASTIT_LOG_FORMAT=json`
//! keeps the boot's stdout and stderr apart. A valid entry still starts and serves.
//!
//! The production half of the same rule (the application's text never reaches a
//! production refusal) needs a non-dev boot, which an unprivileged run cannot make;
//! it is pinned through the view-node crate's own suite instead.

use std::path::{Path, PathBuf};
use std::process::Output;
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

use node_boot::{Boot, dev_refusal_no_reload, lab, node_env, nodes_under_test, write_project};

/// The most a refused `dev` run may take before it is killed.
const WITHIN: Duration = blastit_sys::PROBE_TIMEOUT_DEFAULT;

const BLASTFILE: &str = "entrypoint node \"handler.mjs\"\n\nview page GET \"/*\" {}\n";

/// A parse error on line 2.
const SYNTAX: &str = "export const ok = 1;\nexport function (((\n";

/// A static import of a package nobody installed.
const MISSING: &str = "import 'nope-missing-pkg';\n\
                       export const handler = (req, res) => res.end('ok');\n";

/// A top-level throw on line 3.
const THROW: &str = "export const handler = (req, res) => res.end('ok');\n\
                     // line 2\n\
                     throw new Error('boom from handler');\n";

const VALID: &str = "export const handler = (req, res) => res.end('ok');\n";

/// One fixture project under `CARGO_TARGET_TMPDIR`: removed when the case passes,
/// kept with its files when it panics.
struct Project {
    dir: PathBuf,
    _scratch: Scratch,
}

fn project(name: &str, entry: &str) -> Project {
    let scratch = Scratch::private(
        Path::new(env!("CARGO_TARGET_TMPDIR")),
        "e2e-node-first-boot",
        name,
    );
    let dir = scratch.path().to_path_buf();
    write_project(&dir, BLASTFILE, &[("handler.mjs", entry)]);
    Project {
        dir,
        _scratch: scratch,
    }
}

/// `blastit dev` on `entry` with JSON events, run until it refuses.
fn refused(name: &str, entry: &str) -> Output {
    let project = project(name, entry);
    let node = nodes_under_test().remove(0);
    let env = node_env(&node.path, &[("BLASTIT_LOG_FORMAT", "json")]);
    dev_refusal_no_reload(&project.dir, &lab::Forwarded::from_pairs(&[]), &env, WITHIN)
}

/// Whether a boot's stream announces `ready`, in its JSON form.
fn announced_ready(text: &str) -> bool {
    text.contains("\"event\":\"ready\"")
}

/// The `line` of every `app.output` event on a boot's stdout, one per line. The
/// refusal leaves the boot this way, so its quotes arrive as the event's own string.
fn app_output(stdout: &str) -> String {
    stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|event| event["event"] == "app.output")
        .filter_map(|event| event["line"].as_str().map(str::to_owned))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The refusal of a boot that must not start: a non-zero exit, never `ready` on
/// either stream, and the sentence read back from stdout.
fn refusal_of(output: &Output, label: &str) -> String {
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        output.status.code().is_some_and(|code| code != 0),
        "{label}: a broken entry must refuse the boot with a non-zero exit:\n{stdout}{stderr}"
    );
    assert!(
        !announced_ready(&stdout) && !announced_ready(&stderr),
        "{label}: a refused boot is never ready:\n{stdout}{stderr}"
    );
    let refusal = app_output(&stdout);
    assert!(
        !refusal.is_empty(),
        "{label}: the refusal is an app.output event on stdout:\n{stdout}{stderr}"
    );
    refusal
}

/// A module's syntax error: the class and the message come from the failed import, and
/// the line from `node --check` on the entry, so the refusal names the same place a
/// throw does.
#[test]
fn a_dev_entry_with_a_syntax_error_is_refused_naming_the_class_the_message_and_the_line() {
    let refusal = refusal_of(&refused("syntax", SYNTAX), "syntax");
    assert!(
        refusal
            .lines()
            .any(|line| line.ends_with("require a function name (handler.mjs:2)")),
        "the refusal ends with the message and the line: {refusal}"
    );
    assert!(
        !refusal.contains("(handler.mjs:2) ("),
        "the location is not doubled: {refusal}"
    );
}

#[test]
fn a_dev_entry_that_imports_a_missing_package_is_refused_naming_it_and_the_file() {
    let refusal = refusal_of(&refused("missing", MISSING), "missing");
    assert!(
        refusal.contains("ERR_MODULE_NOT_FOUND")
            && refusal.contains("Cannot find package 'nope-missing-pkg'"),
        "the refusal names the class and the missing package: {refusal}"
    );
    assert!(
        refusal.contains("handler.mjs"),
        "the refusal names the importing file: {refusal}"
    );
    assert!(
        refusal.contains("; install it in the project"),
        "the refusal gives the static fix: {refusal}"
    );
}

#[test]
fn a_dev_entry_that_throws_at_top_level_is_refused_naming_the_error_and_the_line() {
    let refusal = refusal_of(&refused("throw", THROW), "throw");
    assert!(
        refusal.contains("Error: boom from handler"),
        "the refusal names the class and the first line of the message: {refusal}"
    );
    assert!(
        refusal.contains("handler.mjs:3"),
        "the refusal names the file and the line of the throw: {refusal}"
    );
}

#[test]
fn a_valid_dev_entry_still_boots_and_answers_200() {
    let project = project("valid", VALID);
    let node = nodes_under_test().remove(0);
    let env = node_env(&node.path, &[]);
    let boot = Boot::start(&project.dir, "first-boot-valid", &env);
    let reply = boot.get("/");
    assert_eq!(reply.status, 200, "{}", boot.log());
    assert_eq!(reply.body, "ok", "{}", boot.log());
}
