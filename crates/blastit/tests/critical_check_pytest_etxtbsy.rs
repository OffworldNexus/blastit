#![cfg(all(feature = "static", feature = "python"))]
#![allow(clippy::unwrap_used, clippy::expect_used)]
//! `TESTING_PLAN.md` §5 — `blastit check` runs the `BLASTIT_PYTHON` interpreter
//! even while a sibling fork still holds that shim open for writing.
//!
//! `execve` answers `ETXTBSY` to a file that a forked child holds writable, and
//! the child keeps the descriptor until it execs. `check` spawns the interpreter
//! twice: once to ask whether `pytest` imports, once to run the suite. A spawn
//! that gave up on the first refusal would fail the whole check with exit `2`.
//! The real binary is driven here, with the writer held by a real forked child.
//!
//! Both spawns are covered by ONE `#[test]` fn, one after the other: a fork made
//! while another case's holder still has its shim writer open would inherit that
//! writer and keep the shim busy (see `held_shim`).

#[path = "common/check_cli.rs"]
#[allow(dead_code)]
mod check_cli;
#[path = "common/check_suite.rs"]
#[allow(dead_code)]
mod check_suite;
#[path = "common/exec.rs"]
#[allow(dead_code)]
mod exec;
#[path = "common/held_shim.rs"]
mod held_shim;
#[path = "common/pg_upstream.rs"]
#[allow(dead_code)]
mod pg_upstream;
#[path = "common/ports.rs"]
#[allow(dead_code)]
mod ports;
#[path = "common/project.rs"]
#[allow(dead_code)]
mod project;

use std::fs::OpenOptions;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::process::Child;
use std::time::{Duration, Instant};

use blastit_testkit::{child, wait};
use check_cli::{BINARY, command, project, stderr};
use held_shim::hold_shim_open;

/// A store-less app: `check` starts no dbproxy, so the run needs only the shim.
const MANIFEST: &str = "view home GET \"/\" {}\n";

/// How long the test waits for an event from the binary. A timeout, never a
/// delay: a fixed tree reaches each step within milliseconds, and an unfixed
/// tree exits at once on its first refusal and fails the wait.
const EVENT_DEADLINE: Duration = Duration::from_secs(10);

/// The `ENXIO` a non-blocking write-open of a FIFO answers while no reader exists.
const NO_READER: i32 = libc::ENXIO;

/// An interpreter shim that notes each call, answers the import probe with
/// `probe_exit`, and (when given) waits on `gate` before exiting.
fn shim_body(log: &Path, label: &str, probe_exit: u8, gate: Option<&Path>) -> String {
    let wait = gate.map_or(String::new(), |gate| {
        format!("read _ < '{}'\n", gate.display())
    });
    format!(
        "#!/bin/sh\nprintf '{label} %s\\n' \"$1\" >> '{}'\n{wait}exit {probe_exit}\n",
        log.display()
    )
}

/// Spawns `blastit check` in `dir` on the interpreter `python`, for the caller to
/// wait on.
fn spawn_check(dir: &Path, python: &Path) -> Child {
    let tmp = dir.join("tmp");
    let env = [
        (
            "BLASTIT_PYTHON",
            python.to_str().expect("a UTF-8 shim path"),
        ),
        ("TMPDIR", tmp.to_str().expect("a UTF-8 fixture path")),
    ];
    exec::spawn(&mut command(Path::new(BINARY), dir, &["check"], &env))
        .expect("spawn the blastit binary")
}

/// The calls the shims noted, in order.
fn calls(log: &Path) -> Vec<String> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

/// Opens the write end of `fifo` once its reader (the shim) is blocked on it.
fn open_gate(fifo: &Path, child: &mut Child) -> std::fs::File {
    let deadline = Instant::now() + EVENT_DEADLINE;
    loop {
        match OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(fifo)
        {
            Ok(gate) => return gate,
            Err(err) if err.raw_os_error() == Some(NO_READER) => {
                assert!(
                    child.try_wait().expect("poll the binary").is_none()
                        && Instant::now() < deadline,
                    "the binary never ran the interpreter's import probe"
                );
                std::thread::yield_now();
            }
            Err(err) => panic!("open {}: {err}", fifo.display()),
        }
    }
}

/// First spawn: the import probe. The shim is busy until the binary is seen
/// retrying it, so its first `exec` is refused however slow the host is.
fn a_busy_import_probe_is_retried() {
    let project = project("pytest-etxtbsy-probe");
    std::fs::write(project.path("Blastfile"), MANIFEST).expect("the manifest");
    let shim = project.path("python3");
    let log = project.path("calls.log");
    let holder = hold_shim_open(&shim, &shim_body(&log, "probe", 1, None), None);
    let mut child = spawn_check(&project.dir, &shim);
    let retrying = exec::wait_until_sleeping(&mut child, EVENT_DEADLINE);
    drop(holder);
    let output = child::output(&mut child, wait::PATIENCE);
    let stderr = stderr(&output);
    assert!(
        retrying,
        "the probe spawn never retried the busy shim (no retry sleep seen); stderr: {stderr}"
    );
    assert!(
        !stderr.contains("Text file busy"),
        "the busy shim was reported instead of retried; stderr: {stderr}"
    );
    assert!(
        stderr.contains("pytest is not installed"),
        "the shim's probe answer did not reach the check; stderr: {stderr}"
    );
    assert_eq!(calls(&log), ["probe -c"], "stderr: {stderr}");
}

/// Second spawn: the suite. The probe runs a shim that blocks on a FIFO; while
/// it waits, the interpreter path is switched to a busy shim, so only the suite
/// spawn meets `ETXTBSY`. Nothing here is a delay: the swap waits for the probe
/// to be running, and the release waits for the binary's retry sleep.
fn a_busy_suite_spawn_is_retried() {
    let project = project("pytest-etxtbsy-suite");
    std::fs::write(project.path("Blastfile"), MANIFEST).expect("the manifest");
    let log = project.path("calls.log");
    let gate = project.path("probe.gate");
    rustix::fs::mknodat(
        rustix::fs::CWD,
        &gate,
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::from_raw_mode(0o600),
        0,
    )
    .expect("the probe gate FIFO");
    let probe = project.path("probe-shim");
    exec::write_executable(&probe, shim_body(&log, "probe", 0, Some(&gate)));
    let interpreter = project.path("python3");
    std::os::unix::fs::symlink(&probe, &interpreter).expect("the interpreter link");
    let suite = project.path("suite-shim");
    let holder = hold_shim_open(&suite, &shim_body(&log, "suite", 0, None), None);
    let mut child = spawn_check(&project.dir, &interpreter);
    let probe_gate = open_gate(&gate, &mut child);
    // The probe is running and waiting: point the interpreter at the busy shim
    // (an atomic rename, so the path never names nothing), then let it exit.
    let next = project.path("python3.next");
    std::os::unix::fs::symlink(&suite, &next).expect("the next interpreter link");
    std::fs::rename(&next, &interpreter).expect("switch the interpreter");
    drop(probe_gate);
    let retrying = exec::wait_until_sleeping(&mut child, EVENT_DEADLINE);
    drop(holder);
    let output = child::output(&mut child, wait::PATIENCE);
    let stderr = stderr(&output);
    assert!(
        retrying,
        "the suite spawn never retried the busy shim (no retry sleep seen); stderr: {stderr}"
    );
    assert!(
        !stderr.contains("Text file busy"),
        "the busy shim was reported instead of retried; stderr: {stderr}"
    );
    assert_eq!(calls(&log), ["probe -c", "suite -m"], "stderr: {stderr}");
}

/// The bound: a shim still busy when the retry budget is spent keeps today's
/// exit `2` and names the busy exec. The holder is released only after the run
/// has ended, so the busy state is not a timing accident.
fn a_shim_busy_past_the_bound_keeps_exit_two() {
    let project = project("pytest-etxtbsy-held");
    std::fs::write(project.path("Blastfile"), MANIFEST).expect("the manifest");
    let shim = project.path("python3");
    let log = project.path("calls.log");
    let holder = hold_shim_open(&shim, &shim_body(&log, "probe", 0, None), None);
    let tmp = project.path("tmp");
    let env = [
        ("BLASTIT_PYTHON", shim.to_str().expect("a UTF-8 shim path")),
        ("TMPDIR", tmp.to_str().expect("a UTF-8 fixture path")),
    ];
    let output = check_cli::run_bounded(&project.dir, &["check"], &env);
    drop(holder);
    let stderr = stderr(&output);
    assert_eq!(output.status.code(), Some(2), "stderr: {stderr}");
    assert!(
        stderr.contains("Text file busy"),
        "a shim still busy past the bound must name the busy exec; stderr: {stderr}"
    );
    assert!(calls(&log).is_empty(), "a busy shim must not have run");
}

/// The probe spawn, the suite spawn and the bound, in order. Each case drops its
/// holder before the next one starts.
#[test]
fn check_waits_out_a_brief_busy_interpreter_and_gives_up_past_the_bound() {
    a_busy_import_probe_is_retried();
    a_busy_suite_spawn_is_retried();
    a_shim_busy_past_the_bound_keeps_exit_two();
}
