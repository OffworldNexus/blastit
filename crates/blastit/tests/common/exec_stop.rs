//! Holding a child at an `execve` it makes, so a test acts in the window that
//! separates two images of the same pid.
//!
//! `blastit` stage 0 records its pins and then `execve`s stage 1 *in the same
//! pid*. Nothing a test can poll tells it "after the record, before the first
//! instruction of stage 1": a poller that is descheduled misses the window, and a
//! poller that wins by a few microseconds proves nothing. `ptrace` is the real
//! boundary: the kernel stops the tracee inside the `execve`, with the new image
//! mapped and not one instruction of it run, and keeps it there until the tracer
//! lets it go.
//!
//! No production code is involved: the child asks to be traced in `pre_exec`
//! (`PTRACE_TRACEME`), and the tracer is the test itself, its parent. Yama
//! `kernel.yama.ptrace_scope` decides whether that request is allowed at all: 0
//! and 1 allow it, 2 allows it only to a process with `CAP_SYS_PTRACE`, and 3
//! refuses it outright, so on a host at 3 (or at 2 without the capability) the
//! spawn of a traced child fails with `EPERM`.

use std::io;
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

/// Makes `command`'s child ask to be traced by its parent, which stops it with a
/// `SIGTRAP` once its first `execve` completes.
///
/// [`at_exec`] must then be called, from the thread that spawned the child (a
/// tracee belongs to the thread that forked it), or the child never runs.
pub fn traced(command: &mut Command) {
    // SAFETY: the closure runs between `fork` and `execve` and makes one
    // async-signal-safe `ptrace` call; it allocates nothing and touches no lock.
    unsafe {
        command.pre_exec(|| {
            if libc::ptrace(libc::PTRACE_TRACEME, 0 as libc::pid_t, 0_usize, 0_usize) == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

/// The next stop (or end) of the tracee, read without consuming it so that
/// `std::process::Child` can still reap the child itself afterwards.
enum Stop {
    /// A `ptrace` stop: the signal, and the `PTRACE_EVENT_*` (0 for a plain signal).
    Trapped { signal: i32, event: i32 },
    /// The tracee exited or was killed.
    Gone,
}

fn wait_for_stop(pid: libc::pid_t) -> Stop {
    // SAFETY: `info` is a zeroed `siginfo_t` the kernel fills in; `waitid` reads
    // nothing else.
    unsafe {
        let mut info: libc::siginfo_t = std::mem::zeroed();
        let options = libc::WEXITED | libc::WSTOPPED | libc::WNOWAIT;
        loop {
            let rc = libc::waitid(libc::P_PID, pid as libc::id_t, &raw mut info, options);
            // A signal that interrupts the wait is not the child ending: ask again.
            if rc == -1 && std::io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            if rc == -1 || info.si_code != libc::CLD_TRAPPED {
                return Stop::Gone;
            }
            let status = info.si_status();
            return Stop::Trapped {
                signal: status & 0xff,
                event: status >> 8,
            };
        }
    }
}

fn resume(pid: libc::pid_t, request: libc::c_uint, signal: i32) -> bool {
    // SAFETY: a plain `ptrace` request on the tracee this thread owns.
    unsafe { libc::ptrace(request as _, pid, 0_usize, signal as usize) != -1 }
}

/// Lets the traced child `pid` run until it `execve`s an image whose argv
/// satisfies `wanted`, then runs `act` while that image is mapped but has not
/// executed anything, and releases it.
///
/// Returns `true` when `act` succeeded inside that window. Returns `false` when
/// the child ended first (it refused before reaching the `execve`), when `act`
/// failed, or when `bound` passed: a hung child is killed, so the test fails
/// instead of waiting for ever. `bound` is a ceiling, never a delay: the call
/// returns the instant the `execve` is reached.
///
/// Must run on the thread that spawned the child (see [`traced`]).
pub fn at_exec(
    pid: u32,
    bound: Duration,
    wanted: impl Fn(&[Vec<u8>]) -> bool,
    act: impl FnOnce() -> io::Result<()>,
) -> bool {
    let pid = pid as libc::pid_t;
    let (finished, watch) = mpsc::channel::<()>();
    let watchdog = std::thread::spawn(move || {
        if watch.recv_timeout(bound) == Err(RecvTimeoutError::Timeout) {
            // SAFETY: a signal to the child this call was given.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
    });
    let held = hold_at_exec(pid, wanted, act);
    drop(finished);
    let _ = watchdog.join();
    held
}

fn hold_at_exec(
    pid: libc::pid_t,
    wanted: impl Fn(&[Vec<u8>]) -> bool,
    act: impl FnOnce() -> io::Result<()>,
) -> bool {
    // The `SIGTRAP` of the child's own first `execve` (the stage-0 image). A child
    // that is gone here is nobody's to kill.
    if !matches!(wait_for_stop(pid), Stop::Trapped { .. }) {
        return false;
    }
    // From here the child sits in a ptrace stop this helper owns. Every failure
    // below ends in [`abandon`], so no stopped child outlives a failed hold.
    let options = libc::PTRACE_O_TRACEEXEC | libc::PTRACE_O_EXITKILL;
    // SAFETY: a plain `ptrace` request on the tracee this thread owns.
    let armed =
        unsafe { libc::ptrace(libc::PTRACE_SETOPTIONS as _, pid, 0_usize, options as usize) };
    if armed == -1 {
        return abandon(pid);
    }
    let mut deliver = 0;
    loop {
        if !resume(pid, libc::PTRACE_CONT as _, deliver) {
            return abandon(pid);
        }
        let Stop::Trapped { signal, event } = wait_for_stop(pid) else {
            return false;
        };
        deliver = 0;
        if event == libc::PTRACE_EVENT_EXEC {
            let argv = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
            let argv: Vec<Vec<u8>> = argv.split(|byte| *byte == 0).map(<[u8]>::to_vec).collect();
            if wanted(&argv) {
                // Released only when the hold worked and the tracee was let go.
                if act().is_ok() && resume(pid, libc::PTRACE_DETACH as _, 0) {
                    return true;
                }
                return abandon(pid);
            }
        } else {
            // A signal that was not ours to swallow (`SIGCHLD` from a child of
            // the tracee, say) goes on to the tracee as it would have untraced.
            deliver = signal;
        }
    }
}

/// Kills the stopped child this helper still owns, so a failed hold never leaves
/// a stopped boot behind. Always `false`: the hold did not happen.
fn abandon(pid: libc::pid_t) -> bool {
    // SAFETY: a signal to the child this thread holds in its ptrace stop; the
    // child is not reaped until its `Child` handle is waited on.
    unsafe { libc::kill(pid, libc::SIGKILL) };
    false
}
