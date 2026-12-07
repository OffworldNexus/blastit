//! The one way a boot probe ends (`#516`): its process group, then its leader.
//!
//! A boot probe forks one view-class child that leads its own process group
//! (`ChildPlan::pgroup`), so everything the app starts during the trial boot — a
//! `sleep` a Node entry spawned, a helper a PHP extension forked — inherits that
//! group and nothing else. [`end_probe`] is the single end of a probe, whether the
//! app was ready, refused or timed out: it lets the leader finish on its own for a
//! grace period, `SIGKILL`s the group and then the leader, and reaps the leader for a
//! bounded time. The Node and PHP probes both end with it; neither keeps a copy.
//!
//! Two invariants are typed into the code rather than left to the callers:
//!
//! * the group is named only when the leader leads it (`getpgid(pid) == pid`) and is
//!   not the caller's own group, so a probe whose fork never reached `setpgid` gets
//!   the pid kill alone, and no signal can reach the boot's own group or init's;
//! * a pid is signalled only while it is still this process's child. The leader stays
//!   a zombie until [`end_probe`] collects it, which keeps the pid, and so the group
//!   id, reserved for the group kill; a wait that fails means nothing is signalled.

use std::time::{Duration, Instant};

use rustix::io::Errno;
use rustix::process::{Pid as RawPid, WaitId, WaitIdOptions, WaitOptions};

use crate::{ExitStatus, Pid, Signal};

/// How long a killed leader may take to be reaped. A child stuck in uninterruptible
/// sleep cannot hold a refused boot past this.
const REAP_BUDGET: Duration = Duration::from_secs(2);

/// The poll step of both waits.
const POLL: Duration = Duration::from_millis(5);

/// Ends a boot probe: `grace` for the leader to finish on its own, then `SIGKILL` to
/// its whole process group and to the leader, then a bounded reap.
///
/// `grace` is how long the leader may still exit by itself first. A probe that has
/// closed its channel is usually exiting, and that exit's status is the one a refusal
/// quotes; a probe that is ready, silent or failed passes `Duration::ZERO` and is
/// killed at once.
///
/// Returns the leader's status when it was collected within two seconds, and `None`
/// when it was not, or when the pid is no longer this process's child (then nothing
/// was signalled).
pub fn end_probe(pid: Pid, grace: Duration) -> Option<ExitStatus> {
    let raw = leader(pid)?;
    if !settle(raw, grace) {
        return None;
    }
    kill_group(raw);
    let _ = rustix::process::kill_process(raw, Signal::KILL);
    reap(raw)
}

/// Whether `pid` has ended, without collecting it: its status stays for
/// [`end_probe`]. A wait that fails other than by `EINTR` counts as ended, because
/// the pid is then no longer this process's child and the caller must stop waiting.
pub fn has_exited(pid: Pid) -> bool {
    leader(pid).is_some_and(|raw| match ended_now(raw) {
        Ok(ended) => ended,
        Err(err) => err != Errno::INTR,
    })
}

/// The leader as the `rustix` spelling. Init (pid 1) and every other value at or
/// below one are refused: a probe is a child, and must never name init's group.
fn leader(pid: Pid) -> Option<RawPid> {
    if pid.as_raw() <= 1 {
        return None;
    }
    RawPid::from_raw(pid.as_raw())
}

/// One non-blocking, non-reaping look at `raw`: `true` once it has ended.
fn ended_now(raw: RawPid) -> Result<bool, Errno> {
    rustix::process::waitid(
        WaitId::Pid(raw),
        WaitIdOptions::EXITED | WaitIdOptions::NOWAIT | WaitIdOptions::NOHANG,
    )
    .map(|status| status.is_some())
}

/// Waits up to `grace` for `raw` to end, without collecting it. `false` when the
/// wait itself fails, which means the pid is not this process's child any more.
fn settle(raw: RawPid, grace: Duration) -> bool {
    let deadline = Instant::now() + grace;
    loop {
        match ended_now(raw) {
            Ok(true) => return true,
            Ok(false) if Instant::now() < deadline => std::thread::sleep(POLL),
            Ok(false) => return true,
            Err(Errno::INTR) => {}
            Err(_) => return false,
        }
    }
}

/// `SIGKILL` to the leader's group, when the leader leads it and it is not ours.
fn kill_group(raw: RawPid) {
    let Ok(group) = rustix::process::getpgid(Some(raw)) else {
        return;
    };
    if group == raw && group != rustix::process::getpgrp() {
        let _ = rustix::process::kill_process_group(raw, Signal::KILL);
    }
}

/// Collects the leader's status for at most [`REAP_BUDGET`].
fn reap(raw: RawPid) -> Option<ExitStatus> {
    let deadline = Instant::now() + REAP_BUDGET;
    loop {
        match rustix::process::waitpid(Some(raw), WaitOptions::NOHANG) {
            Ok(Some((_, status))) => return ExitStatus::from_raw(status.as_raw()),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(POLL),
            Ok(None) | Err(_) => return None,
        }
    }
}
