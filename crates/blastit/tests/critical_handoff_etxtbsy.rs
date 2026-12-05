#![allow(clippy::unwrap_used, clippy::expect_used)]
//! `TESTING_PLAN.md` §3 — the safe handoff runs the project's own `blastit` even
//! while a sibling fork still holds that shim open for writing.
//!
//! `execve` answers `ETXTBSY` to a file that a forked child holds writable, and
//! the child keeps the descriptor until it execs. A handoff that gave up on the
//! first refusal would print the busy-shim warning and run the global binary,
//! so the shim's marker would never appear. The real binary is driven here, with
//! the writer held by a real forked child, not a stand-in.
//!
//! Both cases live in ONE `#[test]` fn, run one after the other. A fork made
//! while another case's holder still has its shim writer open would inherit
//! that writer and keep the shim busy, so the two holds must never overlap
//! across parallel test threads (see `held_shim`).

#[path = "common/held_shim.rs"]
mod held_shim;
#[path = "common/mkdir.rs"]
#[allow(clippy::duplicate_mod, dead_code)]
mod mkdir;
#[allow(dead_code)]
#[path = "common/project.rs"]
mod project;

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use held_shim::hold_shim_open;
use project::Project;

/// The binary cargo built for this suite.
const BINARY: &str = env!("CARGO_BIN_EXE_blastit");

/// The project's own `blastit`, at the `.venv` candidate §4 probes first.
const SHIM: &str = ".venv/bin/blastit";

/// The warning a shim the handoff could not start prints before the fallback.
const WARNING: &str = "cannot run local binary";

/// A `/bin/sh` shim that records the arguments it was started with.
fn marker_script(marker: &Path) -> String {
    format!(
        "#!/bin/sh\nprintf 'args=%s\\n' \"$*\" > '{}'\n",
        marker.display()
    )
}

/// How long the test waits for the binary to be seen in its retry step. A
/// timeout, never a delay: a fixed tree reaches the step within milliseconds;
/// an unfixed tree exits at once on its first refusal and fails the wait.
const RETRY_DEADLINE: Duration = Duration::from_secs(10);

/// Spawns `blastit fmt` in `dir`, with the same minimal environment a shell
/// gives, for the caller to wait on.
fn spawn_fmt(dir: &Path) -> Child {
    Command::new(BINARY)
        .arg("fmt")
        .current_dir(dir)
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/local/bin")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn the blastit binary")
}

/// `blastit fmt` in `dir`, run to completion.
fn run_fmt(dir: &Path) -> std::process::Output {
    spawn_fmt(dir)
        .wait_with_output()
        .expect("wait for the blastit binary")
}

/// Whether process `pid` is blocked in a sleep syscall right now, read from the
/// kernel's `/proc/<pid>/syscall` (its first field is the syscall number, or
/// `running` / `-1` outside a syscall). The kernel gates that file behind the
/// ptrace access a parent has to its own child (`kernel.yama.ptrace_scope` 0 or
/// 1); a host that refuses it fails the test with that reason, not a false
/// "never retried".
fn is_sleeping(pid: u32) -> bool {
    let line = match std::fs::read_to_string(format!("/proc/{pid}/syscall")) {
        Ok(line) => line,
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => panic!(
            "this host denies reading /proc/{pid}/syscall of the test's own child ({err}); \
             the test needs kernel.yama.ptrace_scope <= 1 and no ptrace-blocking sandbox"
        ),
        // The child exited between the poll and the read.
        Err(_) => return false,
    };
    let number = line
        .split_whitespace()
        .next()
        .and_then(|number| number.parse::<i64>().ok());
    number == Some(libc::SYS_nanosleep) || number == Some(libc::SYS_clock_nanosleep)
}

/// Waits until `child` sleeps, which the handoff does only between two refused
/// `exec`s: it was refused at least once and is retrying. Returns `false` if it
/// never slept within [`RETRY_DEADLINE`], or exited first (an unfixed handoff
/// gives up on the first refusal and falls back).
fn wait_for_retry(child: &mut Child) -> bool {
    let deadline = Instant::now() + RETRY_DEADLINE;
    while Instant::now() < deadline {
        if child.try_wait().expect("poll the binary").is_some() {
            return false;
        }
        if is_sleeping(child.id()) {
            return true;
        }
        std::thread::yield_now();
    }
    false
}

/// A project whose `.venv/bin/blastit` is the shim, returned with its marker path.
fn project_with_shim(tag: &str) -> (Project, PathBuf, PathBuf) {
    let project = Project::new(tag);
    let shim = project.path(SHIM);
    mkdir::create_dirs(shim.parent().expect("the shim's directory"))
        .expect("the venv bin directory");
    let marker = project.path("ran.txt");
    (project, shim, marker)
}

/// Reproduction: the shim is busy for a moment (a sibling fork still holds its
/// write descriptor), and the handoff must wait that out and run the project's
/// own `blastit` rather than the global one.
fn busy_for_a_moment_is_still_run() {
    let (project, shim, marker) = project_with_shim("etxtbsy-brief");
    // Held until the binary is seen retrying, so its first `exec` is refused
    // however slow the host is; released only then, so a handoff that retries
    // finds the shim free. Nothing here is a delay.
    let holder = hold_shim_open(&shim, &marker_script(&marker), None);
    let mut child = spawn_fmt(&project.dir);
    let retrying = wait_for_retry(&mut child);
    drop(holder);
    let output = child.wait_with_output().expect("wait for the binary");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        retrying,
        "the handoff never retried the busy shim (no retry sleep seen); stderr: {stderr}"
    );
    assert!(
        !stderr.contains(WARNING),
        "the busy shim was skipped instead of retried; stderr: {stderr}"
    );
    assert_eq!(
        std::fs::read_to_string(&marker).ok().as_deref(),
        Some("args=fmt\n"),
        "the project's own blastit did not run; stderr: {stderr}"
    );
}

/// The bound: a shim still busy when the retry budget is spent keeps today's
/// warning and fallback, and the shim never runs. The holder is released only
/// after the run has ended, so the busy state is not a timing accident.
fn busy_past_the_bound_keeps_the_warning() {
    let (project, shim, marker) = project_with_shim("etxtbsy-held");
    let holder = hold_shim_open(&shim, &marker_script(&marker), None);
    let output = run_fmt(&project.dir);
    drop(holder);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(WARNING) && stderr.contains("Text file busy"),
        "a shim still busy past the bound must name the busy exec; stderr: {stderr}"
    );
    assert!(
        stderr.contains("continuing with the next candidate or the global binary"),
        "the fallback sentence is missing; stderr: {stderr}"
    );
    assert!(!marker.exists(), "a busy shim must not have run");
}

/// Both cases, in order: the brief busy shim is run, then the held shim keeps
/// the warning. Each case drops its holder before the next one starts.
#[test]
fn the_handoff_waits_out_a_brief_busy_and_gives_up_past_the_bound() {
    busy_for_a_moment_is_still_run();
    busy_past_the_bound_keeps_the_warning();
}
