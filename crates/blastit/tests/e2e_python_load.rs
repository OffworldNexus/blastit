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
        transcript.contains("the Python app did not finish loading within 2000 ms")
            && transcript.contains("BLASTIT_PROBE_TIMEOUT_MS"),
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

/// The CPython 3.15 the immortal-heap case boots with: `BLASTIT_TEST_PYTHON_315`,
/// else the one `uv` finds.
fn python_315() -> Option<PathBuf> {
    let path = match std::env::var_os("BLASTIT_TEST_PYTHON_315") {
        Some(path) => PathBuf::from(path),
        None => exec::uv_find("3.15")?,
    };
    path.is_file()
        .then(|| std::fs::canonicalize(&path).unwrap_or(path))
}

/// §9.2 #9 on CPython 3.15, over the real binary: the preload `boot` event says the
/// heap is immortalised with objects counted, the view serves, and no line says the
/// marker is unknown. A host without CPython 3.15 prints a `SKIP` line and passes.
#[test]
fn a_wsgi_view_on_cpython_315_boots_with_its_heap_immortalised() {
    let Some(python) = python_315() else {
        eprintln!(
            "SKIP a_wsgi_view_on_cpython_315_boots_with_its_heap_immortalised: no CPython 3.15 \
             (uv python install 3.15, or set BLASTIT_TEST_PYTHON_315)"
        );
        return;
    };
    let project = project("immortal-315", ANSWERS);
    let mut running = boot_on_free_port(
        |port| {
            dev_boot(&project.dir, port, Forwarded::from_pairs(&[]))
                .env("BLASTIT_PYTHON", &python)
                .env("BLASTIT_LOG_FORMAT", "json")
                .spawn(port)
        },
        |running| lost_the_port(&text(running)),
    );
    let reply = running
        .wait_answer("/", wait::PATIENCE, |reply| reply.status == 200)
        .expect("the CPython 3.15 view serves");
    assert_eq!(reply.status, 200);
    running.terminate();
    let transcript = running.transcript();

    let preload = running
        .events("boot")
        .into_iter()
        .find(|event| event["stage"].as_str() == Some("preload"))
        .expect("the boot writes a preload event");
    assert_eq!(
        preload["immortalize"].as_str(),
        Some("on"),
        "the 3.15 heap is immortalised:\n{transcript}"
    );
    assert!(
        preload["immortalized"]
            .as_u64()
            .is_some_and(|objects| objects > 0),
        "the pass counted the objects it marked:\n{transcript}"
    );
    assert!(
        !transcript.contains("immortal marker"),
        "no line says the marker is unknown on 3.15:\n{transcript}"
    );
}

/// The pids whose parent is `parent`, read from `/proc`.
fn children_of(parent: u32) -> Vec<u32> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let pid: u32 = entry.file_name().to_str()?.parse().ok()?;
            let stat = std::fs::read_to_string(entry.path().join("stat")).ok()?;
            // The command name sits in parentheses and may hold spaces: the fields after
            // its last `)` read `state ppid …`.
            let ppid: u32 = stat
                .rsplit_once(')')?
                .1
                .split_whitespace()
                .nth(1)?
                .parse()
                .ok()?;
            (ppid == parent).then_some(pid)
        })
        .collect()
}

/// A component the boot forked (`http` or the scheduler) dies while the app is still
/// loading. The watchdog consumes its `SIGCHLD` meanwhile; once the import ends the boot
/// must raise it again and report the death, not serve in silence.
#[test]
fn a_component_that_dies_during_the_load_is_reported_when_the_load_ends() {
    let project = Project::new("load-component-died");
    project.write("Blastfile", MANIFEST);
    let marker = project.path("importing");
    project.write(
        "app.py",
        format!(
            "open({:?}, 'w').close()\nimport time\ntime.sleep(2)\n{ANSWERS}",
            marker.to_string_lossy()
        ),
    );
    let mut running = boot_on_free_port(
        |port| dev_boot(&project.dir, port, limit("120000")).spawn(port),
        |running| lost_the_port(&text(running)),
    );
    wait_for_file(&marker, &mut running);
    let components = children_of(running.child.id());
    assert!(
        !components.is_empty(),
        "the boot forked no component:\n{}",
        text(&running)
    );
    for pid in components {
        // SAFETY: `pid` is a child of the boot that this test is watching.
        unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
    }
    let deadline = Instant::now() + LEAVES_WITHIN;
    let status = loop {
        if let Some(status) = running.child.try_wait().expect("the boot's state") {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = running.kill();
            panic!(
                "a dead component did not end the boot once the load finished:\n{}",
                text(&running)
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    running.drain_readers();
    let all = text(&running);
    assert_eq!(
        status.code(),
        Some(1),
        "a dead component ends the boot:\n{all}"
    );
    // Whichever of the two reports wins the race: the scheduler's closed `ctl.chan`
    // (read before its exit is reaped) or the `*-died` shutdown of the exited component.
    assert!(
        all.contains("-died") || all.contains("closed the channel"),
        "the death is reported:\n{all}"
    );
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
