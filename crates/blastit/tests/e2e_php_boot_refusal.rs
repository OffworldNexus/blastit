//! `TESTING_PLAN.md` §2 (applications & runtimes) and §4 (`blastit dev`): what a
//! boot does with an `entrypoint php` file whose entry is broken, driven through
//! the real binary.
//!
//! The rule these cases pin: a boot refuses **only** when the engine cannot
//! compile the entry, because compiling is the one check that runs no
//! application code. A parse error or a compile-time fatal is refused before
//! `ready`, naming the file and the line. A `require` of a missing file and a
//! top-level `throw` are runtime fatals: the boot still reaches `ready` and the
//! request fails. Nothing in the entry runs at boot. A valid entry is served.

#![allow(clippy::unwrap_used, clippy::expect_used)]
#![cfg(feature = "php")]

use std::path::Path;
use std::time::Duration;

use blastit_testkit::wait;

/// The boot facade every `blastit dev` launch goes through.
#[path = "common/boot.rs"]
#[allow(dead_code)]
mod boot;
#[path = "common/exec.rs"]
#[allow(dead_code)]
mod exec;
#[path = "common/php_host.rs"]
#[allow(dead_code)]
mod php_host;
#[path = "common/ports.rs"]
mod ports;
#[path = "common/project.rs"]
mod project;
#[path = "common/views.rs"]
#[allow(dead_code)]
mod views;

use boot::lab::Forwarded;
use boot::{BootCommand, Running};
use ports::{boot_on_free_port, lost_the_port};
use project::Project;

/// The binary cargo built for this suite.
const BINARY: &str = env!("CARGO_BIN_EXE_blastit");

/// How long a boot may take to refuse, or to announce `ready`.
const BOOT_WITHIN: Duration = Duration::from_secs(30);

/// One view over every request, served by the PHP front controller.
const MANIFEST: &str = "entrypoint php \"public/index.php\"\n\nview app regex '.*' {\n}\n";

/// `blastit dev` on `port` in `dir`, with the host's `libphp` and shim pinned the
/// way the other PHP legs pin them, and JSON events so `ready` is one line.
fn dev_boot(dir: &Path, port: u16, host: &php_host::HostPhp) -> BootCommand {
    BootCommand::new(BINARY)
        .dir(dir)
        .args(&["dev", "--no-reload", "--port", &port.to_string()])
        .inherit(&["LD_LIBRARY_PATH", "HOME", "TMPDIR", "PATH"])
        .budgets(Forwarded::from_pairs(&[]))
        .env("BLASTIT_MEM_HIGH_WATERMARK", "100")
        .env("BLASTIT_LOG_FORMAT", "json")
        .env("BLASTIT_LIBPHP", &host.libphp)
        .env(
            "BLASTIT_PHP_SHIM_DIR",
            host.shim.parent().expect("a shim directory"),
        )
}

/// A project whose front controller is `source`.
fn project(tag: &str, source: &str) -> Project {
    let project = Project::new(tag);
    project.write("Blastfile", MANIFEST);
    project.write("public/index.php", source);
    project
}

/// Whether a boot's stream announces `ready`, in its JSON form.
fn announced_ready(text: &str) -> bool {
    text.contains("\"event\":\"ready\"")
}

/// The `line` of every `app.output` event on a boot's stdout, one per line. A
/// refusal that is decided after the privilege barrier travels this way, and its
/// quotes arrive as the event's own string, so the sentence is read back from here.
fn app_output(stdout: &str) -> String {
    stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|event| event["event"] == "app.output")
        .filter_map(|event| event["line"].as_str().map(str::to_owned))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Boots `source` as the front controller and waits for the boot to finish:
/// its exit code, and each stream kept apart.
fn refused_at_boot(tag: &str, source: &str) -> (Option<i32>, String, String) {
    let host = php_host::require_host_php("a PHP entry refused at boot");
    let project = project(tag, source);
    boot_on_free_port(
        |port| {
            let collected = dev_boot(&project.dir, port, &host).run(BOOT_WITHIN);
            (
                collected.status.and_then(|status| status.code()),
                String::from_utf8_lossy(&collected.stdout).into_owned(),
                String::from_utf8_lossy(&collected.stderr).into_owned(),
            )
        },
        |(_, stdout, stderr)| lost_the_port(&format!("{stdout}{stderr}")),
    )
}

/// A parse error is refused before `ready`. The refusal is read back from the
/// boot's stdout (its `app.output` events), and it names the file, the engine's
/// own message and the line, then the fix.
#[test]
fn a_php_entry_that_does_not_parse_is_refused_before_ready() {
    // The parse error is on line 3: `$x = ;` is not an expression.
    let (code, stdout, stderr) =
        refused_at_boot("php-parse-error", "<?php\necho 'before';\n$x = ;\n");
    assert!(
        code.is_some_and(|code| code != 0),
        "a broken entry must refuse the boot with a non-zero exit, got {code:?}:\n{stdout}{stderr}"
    );
    assert!(
        !announced_ready(&stdout) && !announced_ready(&stderr),
        "a refused boot is never ready:\n{stdout}{stderr}"
    );
    let refusal = app_output(&stdout);
    assert!(
        refusal.contains(r#"route "app": entrypoint php "public/index.php": PHP Parse error"#)
            && refusal.contains("on line 3; fix the error at that line, then start blastit again"),
        "the refusal names the file, the engine's message and the line, then the fix:\n{refusal}"
    );
}

/// A compile-time fatal (a function declared twice) bails out of the compile, and
/// is refused the same way: before `ready`, naming the file.
#[test]
fn a_php_entry_that_fails_to_compile_is_refused_before_ready() {
    let (code, stdout, stderr) =
        refused_at_boot("php-redeclare", "<?php\nfunction f() {}\nfunction f() {}\n");
    assert!(
        code.is_some_and(|code| code != 0),
        "a compile-time fatal must refuse the boot, got {code:?}:\n{stdout}{stderr}"
    );
    assert!(
        !announced_ready(&stdout) && !announced_ready(&stderr),
        "a refused boot is never ready:\n{stdout}{stderr}"
    );
    let refusal = app_output(&stdout);
    // The engine words this fatal differently by minor: PHP 8.4 says
    // `Cannot redeclare function f()`, PHP 8.3 says `Cannot redeclare f()`. Assert
    // only the parts every minor shares, so the same test runs on both.
    assert!(
        refusal.contains("PHP Fatal error")
            && refusal.contains("Cannot redeclare")
            && refusal.contains("f()")
            && refusal.contains("public/index.php")
            && refusal.contains("on line 3"),
        "the refusal names the engine's fatal, the function, the file and the line:\n{refusal}"
    );
}

/// The compile runs no application code: the entry writes a marker when it runs,
/// and the boot reaches `ready` without writing it. One request then runs the
/// entry and writes it.
#[test]
fn the_boot_runs_no_application_code() {
    let host = php_host::require_host_php("a PHP entry that must not run at boot");
    let project = project(
        "php-no-boot-run",
        "<?php\nfile_put_contents(__DIR__ . '/ran', 'x');\nexit;\n",
    );
    let mut running = boot_on_free_port(
        |port| dev_boot(&project.dir, port, &host).spawn(port),
        |running: &Running| lost_the_port(&running.transcript()),
    );
    running
        .wait_event("ready", BOOT_WITHIN)
        .unwrap_or_else(|text| panic!("a valid-to-compile entry reaches ready: {text}"));
    let marker = project.path("public/ran");
    assert!(
        !marker.exists(),
        "the boot ran the entry: {} exists before any request",
        marker.display()
    );
    running
        .wait_answer("/", wait::PATIENCE, |_| true)
        .expect("a request is answered");
    assert!(
        marker.exists(),
        "a request runs the entry, so {} is written",
        marker.display()
    );
    running.terminate();
}

/// A `require` of a missing file is a runtime fatal: the boot still reaches
/// `ready`, and the fault is the request's, not the boot's.
#[test]
fn a_php_entry_with_a_missing_require_still_boots() {
    let host = php_host::require_host_php("a missing require at boot");
    let project = project(
        "php-missing-require",
        "<?php\nrequire 'blastit-no-such-file.php';\necho 'unreached';\n",
    );
    let mut running = boot_on_free_port(
        |port| dev_boot(&project.dir, port, &host).spawn(port),
        |running: &Running| lost_the_port(&running.transcript()),
    );
    running
        .wait_event("ready", BOOT_WITHIN)
        .unwrap_or_else(|text| panic!("a missing require is a request-time fatal: {text}"));
    running.terminate();
}

/// A top-level `throw` is a runtime fatal: the boot still reaches `ready`.
#[test]
fn a_php_entry_that_throws_at_top_level_still_boots() {
    let host = php_host::require_host_php("a top-level throw at boot");
    let project = project(
        "php-top-level-throw",
        "<?php\nthrow new RuntimeException('blastit: boom');\n",
    );
    let mut running = boot_on_free_port(
        |port| dev_boot(&project.dir, port, &host).spawn(port),
        |running: &Running| lost_the_port(&running.transcript()),
    );
    running
        .wait_event("ready", BOOT_WITHIN)
        .unwrap_or_else(|text| panic!("a top-level throw is a request-time fatal: {text}"));
    running.terminate();
}

/// A valid entry boots, reaches `ready`, and answers `200` with its body.
#[test]
fn a_valid_php_entry_boots_and_answers() {
    let host = php_host::require_host_php("a valid PHP entry at boot");
    let project = project("php-valid", "<?php\necho 'blastit-php-ok';\n");
    let mut running = boot_on_free_port(
        |port| dev_boot(&project.dir, port, &host).spawn(port),
        |running: &Running| lost_the_port(&running.transcript()),
    );
    running
        .wait_event("ready", BOOT_WITHIN)
        .unwrap_or_else(|text| panic!("a valid entry reaches ready: {text}"));
    let reply = running
        .wait_answer("/", wait::PATIENCE, |reply| reply.status == 200)
        .expect("a valid PHP entry answers 200");
    assert!(
        reply.body.contains("blastit-php-ok"),
        "the valid entry's body is served: {:?}",
        reply.body
    );
    running.terminate();
}
