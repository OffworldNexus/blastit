//! `TESTING_PLAN.md` §4 (`blastit dev`: live reload) and §2 (applications & runtimes), driven
//! through the real binary and the host's NTS `libphp` with reload **on** (the default): a PHP
//! entry that cannot compile on its first boot does not end `blastit dev` (#679). The boot
//! announces `ready`, every request answers the refusal page `500` (#675) naming the file, PHP's
//! message and the line, the process stays up, and a fix save serves the entry again.
//!
//! The host needs `make php-sapi` and an NTS `libphp`; without them the case panics with the
//! install command, exactly as the sibling PHP suites do (`php_host::require_host_php`).

#![allow(clippy::unwrap_used, clippy::expect_used)]
#![cfg(feature = "php")]

use blastit_testkit::wait;

/// The boot facade every `blastit dev` launch goes through.
#[path = "common/boot.rs"]
#[allow(dead_code)]
mod boot;
#[path = "common/exec.rs"]
#[allow(dead_code)]
mod exec;
#[path = "common/first_boot.rs"]
mod first_boot;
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
use first_boot::{assert_html_page, assert_page};
use ports::{boot_on_free_port, lost_the_port};
use project::Project;

/// The binary cargo built for this suite.
const BINARY: &str = env!("CARGO_BIN_EXE_blastit");

/// One view over every request, served by the PHP front controller.
const MANIFEST: &str = "app \"first\"\nentrypoint php \"index.php\"\n\nview site \"/*\" {}\n";

/// The entry file every case writes.
const ENTRY: &str = "index.php";

/// A parse error on line 3: `$x = ;` is not an expression.
const PARSE_ERROR: &str = "<?php\necho 'before';\n$x = ;\n";

/// A compile-time fatal on line 3: a function declared twice.
const REDECLARED: &str = "<?php\nfunction f() {}\nfunction f() {}\n";

/// Boots `project` on the host's `libphp` with reload on and the JSON event stream, on a free
/// port. The boot must not have exited.
fn boot_project(project: &Project, host: &php_host::HostPhp) -> Running {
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
                .dir(&project.dir)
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

/// The first-boot promise: the boot announces `ready`, `/` answers the refusal page `500` naming
/// each of `names`, the HTML form names `html_name`, and the process is still alive.
fn serves_the_page_on_first_boot(running: &mut Running, html_name: &str, names: &[&str]) {
    running
        .wait_event("ready", wait::PATIENCE)
        .unwrap_or_else(|text| panic!("a broken first boot is still ready: {text}"));
    let reply = running
        .wait_answer("/", wait::PATIENCE, |reply| reply.status == 500)
        .unwrap_or_else(|text| panic!("the boot never answered the refusal page: {text}"));
    assert_page(&reply, names);
    assert_html_page(
        &running.request("GET", "/", &[("Accept", "text/html")]),
        html_name,
    );
    assert!(
        running
            .child
            .try_wait()
            .expect("the boot's state")
            .is_none(),
        "the boot exited on a broken first boot:\n{}",
        running.transcript()
    );
}

/// A fix save is served: `/` answers `200` with `body`.
fn a_fix_is_served(running: &mut Running, body: &str) {
    running
        .wait_answer("/", wait::PATIENCE, |reply| {
            reply.status == 200 && reply.body == body
        })
        .unwrap_or_else(|text| panic!("the fix is never served as `{body}`: {text}"));
}

/// A parse error on the entry's first boot: the page names the file, PHP's message and the line,
/// and a fix save serves the entry.
#[test]
fn a_php_entry_that_does_not_parse_serves_the_refusal_page_on_its_first_boot() {
    let host = php_host::require_host_php("a PHP entry that does not parse on its first boot");
    let project = Project::new("first-boot-php-parse");
    project.write("Blastfile", MANIFEST);
    project.write(ENTRY, PARSE_ERROR);
    let mut running = boot_project(&project, &host);
    serves_the_page_on_first_boot(
        &mut running,
        ENTRY,
        &["index.php", "syntax error", "on line 3"],
    );

    project.write(ENTRY, "<?php\necho 'fixed-php';\n");
    a_fix_is_served(&mut running, "fixed-php");
    running.terminate();
}

/// A compile-time fatal on the entry's first boot is refused the same way: the page names the
/// file, the engine's fatal and the line, and a fix save serves the entry.
#[test]
fn a_php_entry_that_fails_to_compile_serves_the_refusal_page_on_its_first_boot() {
    let host = php_host::require_host_php("a PHP entry that fails to compile on its first boot");
    let project = Project::new("first-boot-php-fatal");
    project.write("Blastfile", MANIFEST);
    project.write(ENTRY, REDECLARED);
    let mut running = boot_project(&project, &host);
    // PHP 8.4 says `Cannot redeclare function f()`, PHP 8.3 `Cannot redeclare f()`: both carry these.
    serves_the_page_on_first_boot(
        &mut running,
        ENTRY,
        &["index.php", "Cannot redeclare", "f()", "on line 3"],
    );

    project.write(ENTRY, "<?php\necho 'fixed-php';\n");
    a_fix_is_served(&mut running, "fixed-php");
    running.terminate();
}
