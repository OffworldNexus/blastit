//! `TESTING_PLAN.md` §4 (`blastit dev`: live reload) and §2 (applications & runtimes):
//! a save that makes the Python app raise, or never finish loading, must not end
//! `blastit dev` (#513). The boot keeps answering with the last working app, prints one
//! warning that names the failure, and applies the next good save. Driven through the real
//! binary with reload **on**, one tiny app per case.

#![allow(clippy::unwrap_used, clippy::expect_used)]
#![cfg(feature = "python")]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use blastit_testkit::wait;

#[path = "common/exec.rs"]
#[allow(dead_code)]
mod exec;
#[path = "common/ports.rs"]
mod ports;
#[path = "common/project.rs"]
mod project;
#[path = "common/views.rs"]
#[allow(dead_code)]
mod views;

/// The boot facade every `blastit dev` launch goes through.
#[path = "common/boot.rs"]
#[expect(dead_code, reason = "this suite uses a subset of the boot facade")]
mod boot;
use boot::{BootCommand, Running};

use boot::lab::Forwarded;
use ports::{boot_on_free_port, lost_the_port};
use project::Project;

/// The binary cargo built for this suite.
const BINARY: &str = env!("CARGO_BIN_EXE_blastit");

/// The lab limit of the non-terminating case: short, and long enough that a healthy
/// interpreter start never reaches it.
const SHORT_LIMIT_MS: &str = "2000";

/// The one-view project every case boots.
const MANIFEST: &str = "app \"app\"\nentrypoint python \"app:application\"\n\n\
                        view app regex '.*' {\n}\n";

/// An app whose one answer is `body`.
fn answering(body: &str) -> String {
    format!(
        "def application(environ, start_response):\n    \
         start_response('200 OK', [('Content-Type', 'text/plain')])\n    \
         return [b'{body}']\n"
    )
}

/// `target/py-sapi`, where `make py-sapi` writes the per-minor CPython shims.
fn python_shim_dir() -> Option<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/py-sapi");
    dir.is_dir().then_some(dir)
}

/// A project whose app answers `body`.
fn project(tag: &str, body: &str) -> Project {
    let project = Project::new(tag);
    project.write("Blastfile", MANIFEST);
    project.write("app.py", answering(body));
    project
}

/// The `blastit dev` command of every case: reload on (the default), an empty
/// environment, the loader variables the embedded CPython needs, and the lab `budgets`.
fn dev_boot(dir: &Path, port: u16, budgets: Forwarded) -> BootCommand {
    let mut boot = BootCommand::new(BINARY)
        .dir(dir)
        .args(&["dev"])
        .args(&["--port", &port.to_string()])
        .inherit(&["LD_LIBRARY_PATH", "HOME", "TMPDIR", "PATH"])
        .budgets(budgets)
        .env("BLASTIT_MEM_HIGH_WATERMARK", "100");
    if let Some(shim) = python_shim_dir() {
        boot = boot.env("BLASTIT_PY_SHIM_DIR", shim);
    }
    boot
}

/// The lab budgets of a case that shortens the probe limit to `millis`.
fn limit(millis: &str) -> Forwarded {
    Forwarded::from_pairs(&[(boot::lab::PROBE_TIMEOUT_MS, millis)])
}

/// Everything a running boot wrote, on either stream.
fn text(running: &Running) -> String {
    format!("{}{}", running.stdout_text(), running.stderr_text())
}

/// Waits until the boot answers `/` with `body`: the app that is served now.
fn answers(running: &mut Running, body: &str) {
    let reply = running
        .wait_answer("/", wait::PATIENCE, |reply| {
            reply.status == 200 && reply.body == body
        })
        .unwrap_or_else(|err| panic!("the boot never answered `{body}`: {err}"));
    assert_eq!(reply.body, body);
}

/// Waits until the boot's output contains `needle`, and fails if the boot exits first.
fn output_names(running: &mut Running, needle: &str) {
    let deadline = Instant::now() + wait::PATIENCE;
    while !text(running).contains(needle) {
        assert!(
            running
                .child
                .try_wait()
                .expect("the boot's state")
                .is_none(),
            "the boot exited before it named `{needle}`:\n{}",
            text(running)
        );
        assert!(
            Instant::now() < deadline,
            "the boot never named `{needle}`:\n{}",
            text(running)
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A save that makes the app raise is refused with its sentence: the boot is still
/// running, the old app still answers, and the next good save is served.
#[test]
fn a_save_that_raises_keeps_the_last_working_app_and_a_later_good_save_is_applied() {
    let project = project("reload-raises", "ok");
    let mut running = boot_on_free_port(
        |port| dev_boot(&project.dir, port, limit("30000")).spawn(port),
        |running| lost_the_port(&text(running)),
    );
    answers(&mut running, "ok");

    project.write("app.py", "raise RuntimeError(\"boom\")\n");
    output_names(&mut running, "boom");
    answers(&mut running, "ok");
    assert!(
        running
            .child
            .try_wait()
            .expect("the boot's state")
            .is_none(),
        "a refused save ends no boot:\n{}",
        text(&running)
    );

    project.write("app.py", answering("new"));
    answers(&mut running, "new");
    running.terminate();
}

/// A save whose import ends the process with a clean exit is refused: the app never
/// finished loading, so the probe's exit alone is not a load. One warning names it, the
/// old app keeps answering, and the next good save is served.
#[test]
fn a_save_that_ends_the_process_while_loading_is_refused_and_a_later_good_save_is_applied() {
    let project = project("reload-exits", "ok");
    let mut running = boot_on_free_port(
        |port| dev_boot(&project.dir, port, limit("30000")).spawn(port),
        |running| lost_the_port(&text(running)),
    );
    answers(&mut running, "ok");

    project.write("app.py", "import os\nos._exit(0)\n");
    output_names(
        &mut running,
        "the Python app ended the process while it was loading",
    );
    assert!(
        text(&running).contains("the last working version still serves"),
        "the refusal does not say the old version still serves:\n{}",
        text(&running)
    );
    answers(&mut running, "ok");
    assert!(
        running
            .child
            .try_wait()
            .expect("the boot's state")
            .is_none(),
        "a save that ends its process ends no boot:\n{}",
        text(&running)
    );

    project.write("app.py", answering("new"));
    answers(&mut running, "new");
    running.terminate();
}

/// A save whose import never finishes is refused at the probe limit: one warning with the
/// limit's sentence, the old app keeps answering, and the next good save is served.
#[test]
fn a_save_that_never_finishes_loading_is_refused_at_the_limit_and_a_later_good_save_is_applied() {
    let project = project("reload-loops", "ok");
    let mut running = boot_on_free_port(
        |port| dev_boot(&project.dir, port, limit(SHORT_LIMIT_MS)).spawn(port),
        |running| lost_the_port(&text(running)),
    );
    answers(&mut running, "ok");

    project.write("app.py", "while True:\n    pass\n");
    output_names(
        &mut running,
        "the Python app did not finish loading within 2000 ms",
    );
    answers(&mut running, "ok");
    assert!(
        running
            .child
            .try_wait()
            .expect("the boot's state")
            .is_none(),
        "a save that never loads ends no boot:\n{}",
        text(&running)
    );

    project.write("app.py", answering("new"));
    answers(&mut running, "new");
    running.terminate();
}
