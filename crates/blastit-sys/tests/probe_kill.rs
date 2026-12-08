#![allow(clippy::unwrap_used, clippy::expect_used)]
//! `blastit_sys::end_probe`: the one way a boot probe ends (`#516`), over real
//! forked children.
//!
//! * `end_probe_kills_the_group_and_the_grandchild_it_started`: a probe-shaped child
//!   leads its own group and starts a `sleep` in it. Ending the probe takes the
//!   `sleep` down too, not just the leader.
//! * `end_probe_keeps_the_status_of_a_leader_that_exits_within_the_grace`: a leader
//!   that exits on its own inside the grace reports its real exit code.
//! * `a_leader_that_never_made_a_group_is_killed_by_pid_alone`: a child that never
//!   led a group is killed by its pid, and the group kill never names the caller's.
//! * `end_probe_signals_nothing_for_a_child_already_reaped`: a pid this process
//!   has already collected is not signalled again.
//! * `end_probe_never_names_init`: pid 1 is refused before any signal is sent.
//!
//! `fork` refuses a multi-threaded process and libtest runs every test on a thread,
//! so the forks here use `fork_unchecked`. The child only makes async-signal-safe
//! libc calls before it execs, pauses or exits.

use std::fs::File;
use std::io::Read;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};

use blastit_sys::{ExitStatus, Fork, Pid, end_probe, fork_unchecked, pipe};

/// How long a grandchild may take to be seen as ended after its group is killed.
const WITHIN: Duration = Duration::from_secs(2);

/// What a host without a runnable `/bin/sleep` is told. Without it the grandchild
/// `_exit(127)`s at once, and every "it ended" check below would pass for nothing.
const NEED_SLEEP: &str = "/bin/sleep is not an executable file, so the probe test has no \
     grandchild to start: install coreutils (Debian/Ubuntu: `apt install coreutils`; \
     Alpine: `apk add coreutils`)";

/// The likely causes of a grandchild's failed `execv` of `/bin/sleep` after the
/// pre-check passed, and the usual fix.
const EXEC_FAILED: &str = "likely causes: /bin/sleep is missing or not executable, sits on a \
     noexec mount, or is a wrong-architecture binary; the usual fix is `apt install \
     coreutils` (Alpine: `apk add coreutils`)";

/// `/bin/sleep 600`, spelled before the fork so the child only passes pointers.
struct SleepArgv {
    _path: std::ffi::CString,
    _arg: std::ffi::CString,
    pointers: [*const libc::c_char; 3],
}

impl SleepArgv {
    fn new() -> Self {
        let runnable = std::fs::metadata("/bin/sleep")
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0);
        assert!(runnable, "{NEED_SLEEP}");
        let path = std::ffi::CString::new("/bin/sleep").expect("no NUL");
        let arg = std::ffi::CString::new("600").expect("no NUL");
        let pointers = [path.as_ptr(), arg.as_ptr(), std::ptr::null()];
        Self {
            _path: path,
            _arg: arg,
            pointers,
        }
    }
}

/// A child that leads its own group, starts `/bin/sleep` in it and reports that pid on
/// `report`, then waits to be killed. `exec_status` is the write end of a `CLOEXEC`
/// pipe: the grandchild's successful `execv` closes it, so the reader sees EOF; a
/// failed `execv` writes its errno there (4 bytes) before exiting. It only makes
/// async-signal-safe calls.
fn lead_with_grandchild(report: &OwnedFd, exec_status: &OwnedFd, argv: &SleepArgv) -> ! {
    // SAFETY: `setpgid`, `fork`, `execv`, `write`, `close`, `pause` and `_exit` are all
    // async-signal-safe, and the argv pointers were built before the fork and are
    // still valid in this copy of the process. `last_os_error` only reads `errno`.
    unsafe {
        libc::setpgid(0, 0);
        let grandchild = libc::fork();
        if grandchild < 0 {
            libc::_exit(126);
        }
        if grandchild == 0 {
            libc::execv(argv.pointers[0], argv.pointers.as_ptr());
            let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            let bytes = errno.to_ne_bytes();
            libc::write(exec_status.as_raw_fd(), bytes.as_ptr().cast(), bytes.len());
            libc::_exit(127);
        }
        // The leader's own copy must go, or the reader never sees EOF.
        libc::close(exec_status.as_raw_fd());
        let bytes = grandchild.to_ne_bytes();
        libc::write(report.as_raw_fd(), bytes.as_ptr().cast(), bytes.len());
        loop {
            libc::pause();
        }
    }
}

/// A child that leads its own group and exits with `code` at once.
fn lead_and_exit(code: i32) -> ! {
    // SAFETY: `setpgid` and `_exit` are async-signal-safe.
    unsafe {
        libc::setpgid(0, 0);
        libc::_exit(code)
    }
}

/// A child that never leads a group: it stays in the test's own.
fn pause_without_group() {
    // SAFETY: `pause` is async-signal-safe.
    unsafe {
        loop {
            libc::pause();
        }
    }
}

/// Forks `child`, which ends the process and never returns, and gives the parent its
/// pid. (`FnOnce() -> !` is unstable on the MSRV, so the bound is `()` and a child that
/// did return would exit `127`.)
fn fork_child(child: impl FnOnce()) -> Pid {
    // SAFETY: the child only runs the async-signal-safe calls its own function makes.
    match unsafe { fork_unchecked() }.expect("fork") {
        Fork::Child => {
            child();
            // SAFETY: a forked test child must never run the harness again.
            unsafe { libc::_exit(127) }
        }
        Fork::Parent(pid) => pid,
    }
}

/// Whether `pid` has ended: no `/proc` entry, or a zombie nothing has collected.
fn ended(pid: i32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Err(_) => true,
        Ok(stat) => stat
            .rsplit_once(')')
            .is_some_and(|(_, rest)| matches!(rest.trim_start().chars().next(), Some('Z' | 'X'))),
    }
}

/// Polls [`ended`] for up to `within`.
fn ended_within(pid: i32, within: Duration) -> bool {
    let deadline = Instant::now() + within;
    loop {
        if ended(pid) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Kills a process a case started and may have left running.
struct Leftover(i32);

impl Drop for Leftover {
    fn drop(&mut self) {
        if ended(self.0) {
            return;
        }
        if let Some(pid) = rustix::process::Pid::from_raw(self.0) {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
        }
    }
}

#[test]
fn end_probe_kills_the_group_and_the_grandchild_it_started() {
    let argv = SleepArgv::new();
    let (report_read, report_write) = pipe().expect("pipe");
    let (exec_read, exec_write) = pipe().expect("pipe");
    let leader = fork_child(|| lead_with_grandchild(&report_write, &exec_write, &argv));
    // Declared before the grandchild's guard, so a panic kills the grandchild first.
    let _leader_guard = Leftover(leader.as_raw());
    drop(report_write);
    drop(exec_write);
    let mut bytes = [0_u8; 4];
    File::from(report_read)
        .read_exact(&mut bytes)
        .expect("the leader reports its grandchild");
    let grandchild = i32::from_ne_bytes(bytes);
    let _grandchild_guard = Leftover(grandchild);
    // EOF: the grandchild's execv succeeded and closed the pipe, so `/bin/sleep` runs.
    // Four bytes: the execv failed and the grandchild wrote its errno before exiting.
    let mut status = Vec::new();
    File::from(exec_read)
        .read_to_end(&mut status)
        .expect("read the grandchild's exec status");
    match status.as_slice() {
        [] => {}
        [a, b, c, d] => {
            let errno = i32::from_ne_bytes([*a, *b, *c, *d]);
            let text = std::io::Error::from_raw_os_error(errno);
            panic!(
                "grandchild {grandchild} exited before it slept: execv of /bin/sleep failed \
                 (errno {errno}: {text}); {EXEC_FAILED}"
            );
        }
        other => panic!(
            "grandchild {grandchild} wrote {} exec-status bytes, expected none or 4",
            other.len()
        ),
    }
    assert!(
        !ended(grandchild),
        "grandchild {grandchild} has ended although its execv succeeded"
    );

    assert_eq!(
        end_probe(leader, Duration::ZERO),
        Some(ExitStatus::Signal(libc::SIGKILL)),
        "the leader was killed and reaped"
    );
    assert!(
        ended_within(grandchild, WITHIN),
        "the sleep {grandchild} the leader started is in its group, so it ended with it"
    );
}

#[test]
fn end_probe_keeps_the_status_of_a_leader_that_exits_within_the_grace() {
    let leader = fork_child(|| lead_and_exit(3));
    assert_eq!(
        end_probe(leader, Duration::from_secs(2)),
        Some(ExitStatus::Code(3)),
        "a leader that finishes inside the grace keeps its own status"
    );
}

#[test]
fn a_leader_that_never_made_a_group_is_killed_by_pid_alone() {
    let child = fork_child(pause_without_group);
    assert_eq!(
        end_probe(child, Duration::ZERO),
        Some(ExitStatus::Signal(libc::SIGKILL)),
        "the pid is killed even though it never led a group"
    );
}

#[test]
fn end_probe_signals_nothing_for_a_child_already_reaped() {
    let child = fork_child(|| lead_and_exit(0));
    let raw = rustix::process::Pid::from_raw(child.as_raw()).expect("a child pid");
    let reaped = rustix::process::waitpid(Some(raw), rustix::process::WaitOptions::empty())
        .expect("collect the child")
        .expect("a status");
    assert_eq!(reaped.0, raw, "the child we forked was collected");
    assert_eq!(
        end_probe(child, Duration::ZERO),
        None,
        "a pid this process has already collected is not signalled"
    );
}

#[test]
fn end_probe_never_names_init() {
    let init = Pid::from_raw(1).expect("pid 1 is positive");
    assert_eq!(
        end_probe(init, Duration::ZERO),
        None,
        "init is refused before any signal is sent"
    );
}
