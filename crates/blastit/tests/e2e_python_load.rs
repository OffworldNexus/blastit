//! `TESTING_PLAN.md` §2 (applications & runtimes) and §4 (`blastit dev`: clean shutdown):
//! what a boot does while a Python (WSGI) app is loading — driven through the real
//! binary, one tiny app per case.
//!
//! The app is imported once before the port opens. An import that raises is refused at
//! boot (covered by `e2e_dev.rs`); these legs cover the other ways a load goes wrong:
//! an import that never finishes is refused at the boot-probe limit
//! (`BLASTIT_PROBE_TIMEOUT_MS`, shortened here through the typed lab-budget list, never
//! an environment hook in the product), an import that is slow but in time is served, and
//! `SIGTERM` stops a boot that is still loading.

#![allow(clippy::unwrap_used, clippy::expect_used)]
#![cfg(feature = "python")]

use std::net::TcpStream;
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

/// The lab limit of the refusal leg: short enough to keep the leg quick, long enough
/// that a healthy interpreter start (a few hundred ms) never reaches it.
const SHORT_LIMIT_MS: &str = "2000";

/// How long a boot may take to leave after the limit passed or after `SIGTERM`.
const LEAVES_WITHIN: Duration = Duration::from_secs(15);

/// The one-view project every case boots.
const MANIFEST: &str = "app \"app\"\nentrypoint python \"app:application\"\n\n\
                        view app regex '.*' {\n}\n";

/// An app that answers `ok`.
const ANSWERS: &str = "def application(environ, start_response):\n    \
                       start_response('200 OK', [('Content-Type', 'text/plain')])\n    \
                       return [b'ok']\n";

/// `target/py-sapi`, where `make py-sapi` writes the per-minor CPython shims.
fn python_shim_dir() -> Option<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/py-sapi");
    dir.is_dir().then_some(dir)
}

/// A project whose app module is `app_source`.
fn project(tag: &str, app_source: &str) -> Project {
    let project = Project::new(tag);
    project.write("Blastfile", MANIFEST);
    project.write("app.py", app_source);
    project
}

/// The `blastit dev` command of every case: an empty environment, the loader
/// variables the embedded CPython needs, and the lab `budgets`.
fn dev_boot(dir: &Path, port: u16, budgets: Forwarded) -> BootCommand {
    let mut boot = BootCommand::new(BINARY)
        .dir(dir)
        .args(&["dev", "--no-reload"])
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

/// Whether something still accepts connections on `port`.
fn listening(port: u16) -> bool {
    TcpStream::connect(("127.0.0.1", port)).is_ok()
}

/// Everything a running boot wrote, on either stream.
fn text(running: &Running) -> String {
    format!("{}{}", running.stdout_text(), running.stderr_text())
}

/// Waits until `marker` exists: the app reached its import, so the boot is loading.
fn wait_for_file(marker: &Path, running: &mut Running) {
    let deadline = Instant::now() + wait::PATIENCE;
    while !marker.exists() {
        assert!(
            running
                .child
                .try_wait()
                .expect("the boot's state")
                .is_none(),
            "the boot exited before the app was imported:\n{}",
            text(running)
        );
        assert!(
            Instant::now() < deadline,
            "the app was never imported:\n{}",
            text(running)
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// An import that never finishes is refused when the boot-probe limit passes: one
/// sentence naming the app, the limit and the variable that raises it, exit `1`, no
/// listener left behind.
#[test]
fn an_app_that_never_finishes_loading_is_refused_at_the_limit() {
    let project = project("load-loop", "while True:\n    pass\n");
    let (status, transcript, port, elapsed) = boot_on_free_port(
        |port| {
            let started = Instant::now();
            let collected =
                dev_boot(&project.dir, port, limit(SHORT_LIMIT_MS)).run(LEAVES_WITHIN * 2);
            let transcript = format!(
                "{}{}",
                String::from_utf8_lossy(&collected.stdout),
                String::from_utf8_lossy(&collected.stderr)
            );
            (collected.status, transcript, port, started.elapsed())
        },
        |(_, transcript, _, _)| lost_the_port(transcript),
    );
    assert_eq!(
        status.and_then(|status| status.code()),
        Some(1),
        "the boot must refuse with exit 1:\n{transcript}"
    );
    assert!(
        transcript.contains(
            "app:application did not finish loading within 2 s; raise \
             BLASTIT_PROBE_TIMEOUT_MS if it is slow on purpose"
        ),
        "the refusal names the app, the limit and the variable:\n{transcript}"
    );
    assert!(
        elapsed >= Duration::from_secs(2),
        "the boot gave up before the limit ({elapsed:?}):\n{transcript}"
    );
    assert!(!listening(port), "a refused boot leaves no listener");
}

/// A load that is slow but inside the limit is served, as it always was.
#[test]
fn a_slow_load_inside_the_limit_is_served() {
    let project = project(
        "load-slow",
        &format!("import time\ntime.sleep(1.5)\n{ANSWERS}"),
    );
    let mut running = boot_on_free_port(
        |port| dev_boot(&project.dir, port, limit("30000")).spawn(port),
        |running| lost_the_port(&text(running)),
    );
    let reply = running
        .wait_answer("/", wait::PATIENCE, |reply| reply.status == 200)
        .expect("a slow but in-time load is served");
    assert_eq!(reply.status, 200);
    running.terminate();
}

/// `SIGTERM` stops a boot that is still loading the app: it exits `0`, as any stop does,
/// and releases the port. (It used to be blocked behind the import until `SIGKILL`.)
#[test]
fn sigterm_stops_a_boot_that_is_still_loading() {
    let project = Project::new("load-sigterm");
    project.write("Blastfile", MANIFEST);
    let marker = project.path("importing");
    project.write(
        "app.py",
        format!(
            "open({:?}, 'w').close()\nwhile True:\n    pass\n",
            marker.to_string_lossy()
        ),
    );
    let mut running = boot_on_free_port(
        |port| dev_boot(&project.dir, port, limit("120000")).spawn(port),
        |running| lost_the_port(&text(running)),
    );
    wait_for_file(&marker, &mut running);
    running.sigterm();
    let deadline = Instant::now() + LEAVES_WITHIN;
    let status = loop {
        if let Some(status) = running.child.try_wait().expect("the boot's state") {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = running.kill();
            panic!(
                "SIGTERM did not stop a boot that is still loading the app:\n{}",
                text(&running)
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    running.drain_readers();
    assert_eq!(
        status.code(),
        Some(0),
        "a stop during the load is a clean exit:\n{}",
        text(&running)
    );
    assert!(!listening(running.port), "the port is released");
}
