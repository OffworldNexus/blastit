//! The kernel's answer: a short-lived child drops to a uid and calls
//! `access(2)` on each target, and the parent waits for the answer within
//! `PROBE_TIMEOUT`.

use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use blastit_sys::{Fork, Pid, pipe};

use super::types::{DroppedTo, Target};
use super::wire::{read_answer, write_answer};

/// How long a probe waits for its child to answer.
///
/// The child only drops, `access(2)`s a handful of paths and writes ten bytes,
/// so a second is enormous — it is here so that a directory on a sick mount
/// cannot hang the boot.
const PROBE_TIMEOUT: Duration = Duration::from_secs(1);

/// What a probe asks of every [`Target`] it is given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Probe {
    /// Read and traverse it: what the interpreter and the application are read
    /// through.
    Read,
    /// Execute it: what a child `execve`s.
    Execute,
    /// Write to it: what no path on `sys.path` — and no directory above one —
    /// may allow another uid.
    #[cfg_attr(not(feature = "python"), allow(dead_code))]
    Write,
}

impl Probe {
    /// The `access(2)` bits the child asks for.
    pub(super) const fn bits(self) -> libc::c_int {
        match self {
            Self::Read => libc::R_OK | libc::X_OK,
            Self::Execute => libc::X_OK,
            Self::Write => libc::W_OK,
        }
    }

    /// Whether a *successful* `access(2)` is the answer this probe is looking
    /// for.
    ///
    /// The read and execute checks ask "can this uid reach it", and a failure is
    /// what they are looking for. `Write` asks the opposite — "may this uid
    /// write it" — so the child reports the first target where `access(2)`
    /// *succeeds*, and "nothing was reported" means "nothing is writable".
    pub(super) const fn wants_grant(self) -> bool {
        matches!(self, Self::Write)
    }

    /// Whether the sticky bit is read for this question.
    ///
    /// It is only ever an exemption, and only for the *write* question: a
    /// `/tmp`-style directory stops a uid unlinking or renaming an entry it does
    /// not own, which is the second way into a `sys.path` entry. For the entry
    /// itself nothing changes — the sticky bit does not stop a *new* file being
    /// created — so [`Target::child`] is what it is read for.
    pub(super) const fn reads_sticky(self) -> bool {
        matches!(self, Self::Write)
    }
}

/// What a probe found: the target that answered it, and what the kernel and the
/// filesystem said about the path the answer is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Verdict {
    /// Index into the targets that were probed.
    pub index: usize,
    /// How many directories *above* the answered path the path the refusal is
    /// about is; `0` means the answered path itself. Only the read and execute
    /// answers walk upwards.
    pub depth: usize,
    /// (mode) The permission bits of the path the refusal is about.
    pub mode: u32,
    /// The uid that owns it.
    pub uid: u32,
    /// Its gid.
    pub gid: u32,
    /// The errno `access(2)` gave, when it gave one (the write question is
    /// answered by success, which has no errno).
    pub errno: i32,
}

/// A check that had to be killed before it answered.
///
/// The child that asks the kernel is inside a syscall on [`TimedOut::path`] — a
/// hung mount, an unreachable network filesystem — and the mode bits would need
/// a `stat` through the same filesystem, so they are *not* consulted: the boot
/// refuses instead, and names the path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimedOut {
    /// The path the child was on when the deadline passed.
    pub path: PathBuf,
}

impl TimedOut {
    /// The sentence an operator reads.
    pub fn message(&self) -> String {
        format!(
            "the visibility check on {} did not answer in {} s: the child blastit asks the \
             kernel with is inside a syscall on it, and blastit refuses to serve code it \
             could not check. Look at that path — a hung mount, an unreachable network \
             filesystem — and at what is above it",
            self.path.display(),
            PROBE_TIMEOUT.as_secs_f32(),
        )
    }
}

/// What a probe had to say.
#[derive(Debug)]
pub enum Spoken {
    /// The kernel says every target is fine.
    Fine,
    /// The kernel answers about one of them.
    Found(Verdict),
    /// The probe could not run at all — no pipe, no fork, or a child that could
    /// not drop to the uid — so the mode bits are the only answer there is. What
    /// went wrong is not something a caller can act on: the fallback is the same
    /// whichever way the kernel went unasked.
    NoProbe,
}

/// Asks the kernel, as `uid` would, about every target in `targets`.
///
/// The answer comes from a short-lived child: it `fork`s, drops to `uid` — the
/// same setgroups/setgid/setuid sequence a view goes through, so the *group*
/// class and any ACL are the ones a view would meet — and calls `access(2)` on
/// each target in turn. It notes each target it starts on, so a child that never
/// answers can be named, and it reports the mode, owner and group of the path
/// the answer is about, so the parent never has to `stat` at all.
///
/// `hooks` is the live interpreter's fork protocol, exactly as
/// [`crate::forking::fork`] takes it: a wheel install forks under it (§9.3), and
/// the standalone binary's stage 0 has no interpreter at all (`None`).
///
/// # Errors
///
/// [`TimedOut`], when the child did not answer before [`PROBE_TIMEOUT`]: the
/// caller refuses rather than ask the same hung filesystem for the mode bits. The
/// child is killed and reaped without blocking; what is left of it, if anything,
/// is init's own supervisor's to reap.
pub fn probe(
    targets: &[Target],
    uid: u32,
    ask: Probe,
    hooks: Option<crate::py::PyForkHooks<'_>>,
    dropped: &DroppedTo,
) -> Result<Spoken, TimedOut> {
    if targets.is_empty() {
        return Ok(Spoken::Fine);
    }
    let (read_end, write_end) = match pipe() {
        Ok(pair) => pair,
        Err(_) => return Ok(Spoken::NoProbe),
    };
    let deadline = Instant::now() + PROBE_TIMEOUT;
    let forked = crate::forking::fork(hooks);
    match forked {
        Ok(Fork::Child) => {
            drop(read_end);
            // The child never returns: no unwinding, no destructors, nothing of
            // the parent's state that a `fork` could have copied half-written.
            write_answer(write_end.as_raw_fd(), uid, targets, ask, dropped);
            // SAFETY: `_exit` is async-signal-safe and never returns.
            unsafe { libc::_exit(0) }
        }
        Ok(Fork::Parent(pid)) => {
            drop(write_end);
            let answer = read_answer(read_end.as_raw_fd(), targets, deadline);
            reap(pid, deadline);
            answer
        }
        Err(_) => Ok(Spoken::NoProbe),
    }
}

/// Reaps the probe child, without ever blocking the boot for longer than the
/// deadline it was given.
///
/// `waitpid(WNOHANG)` until the deadline, then `SIGKILL` and one last
/// non-blocking wait: a child that is still inside a syscall cannot be waited
/// for at all, and init's own supervisor reaps whatever is left.
fn reap(pid: Pid, deadline: Instant) {
    loop {
        if reap_once(pid) {
            return;
        }
        if Instant::now() >= deadline {
            // SAFETY: `kill` takes a pid and a signal number.
            unsafe { libc::kill(pid.as_raw(), libc::SIGKILL) };
            reap_once(pid);
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// One `waitpid(WNOHANG)`: true when the child is gone.
fn reap_once(pid: Pid) -> bool {
    let mut status = 0;
    // SAFETY: `waitpid` writes one status word into `status`, and the child is
    // this process's own.
    let waited = unsafe { libc::waitpid(pid.as_raw(), &mut status, libc::WNOHANG) };
    waited == pid.as_raw() || waited == -1
}
