//! The `ctl.chan` writer: `SPAWNED`, `EXITED`, `DRAIN` and `RELOAD` out to the
//! scheduler, each bounded by [`SEND_CTL_TIMEOUT`] so a wedged scheduler cannot
//! wedge init (§3, §8).

use std::os::fd::{AsFd, BorrowedFd};
use std::time::Duration;

use blastit_frame::{Ctl, Frame};
use blastit_sys::send_with_fd;

use crate::child::{wait_writable, Deadline};

use super::Supervisor;

/// How long init waits for room on `ctl.chan` before it decides the scheduler
/// is gone.
///
/// `ctl.chan` carries a handful of bytes per message and its reader never stops
/// reading, so a full pipe means the scheduler is wedged or dead. Waiting
/// forever would wedge init with it, which is exactly what the reap loop must
/// not do.
pub const SEND_CTL_TIMEOUT: Duration = Duration::from_secs(1);

/// Why a write of one `ctl.chan` message stopped short.
#[derive(Clone, Debug, PartialEq, Eq)]
enum CtlWriteError {
    /// The write itself failed with this errno.
    Write(rustix::io::Errno),
    /// The scheduler took nothing for the whole of [`SEND_CTL_TIMEOUT`], with
    /// the reason to log.
    Wedged(String),
}

impl CtlWriteError {
    /// Whether this error says the scheduler's end of `ctl.chan` is gone.
    fn peer_gone(&self) -> bool {
        match self {
            CtlWriteError::Write(err) => ctl_peer_gone(err.raw_os_error()),
            CtlWriteError::Wedged(_) => false,
        }
    }
}

impl<'a> Supervisor<'a> {
    /// Writes one `ctl.chan` message; a failure here is fatal unless the
    /// scheduler was already gone when the shutdown began.
    ///
    /// The socket is non-blocking, so a scheduler that stopped reading cannot
    /// wedge init: the write is retried for at most [`SEND_CTL_TIMEOUT`], and a
    /// timeout means the scheduler is gone and the whole container has to go
    /// with it (§8: init must not pretend a dead component is alive).
    ///
    /// The one exception is [`ctl_failure_is_fatal`]'s: a scheduler that closed
    /// the channel during or after `drain` is the closed-fd arm by another
    /// name, and a message nobody can act on must not turn a clean `SIGTERM`
    /// into exit `1` (§1.1, finding F4).
    pub(super) fn send_ctl(&mut self, message: &Ctl) {
        let mut bytes = Vec::new();
        if let Err(err) = self
            .limits
            .encode(&Frame::Ctl(message.clone()), 0, &mut bytes)
        {
            self.fail(&format!("encoding a ctl.chan message: {err}"));
        }
        let Some(ctl) = self.ctl.as_ref().map(AsFd::as_fd) else {
            // The scheduler is gone; nothing can act on the message any more.
            return;
        };
        match write_ctl(ctl, &bytes, Deadline::after(SEND_CTL_TIMEOUT)) {
            Ok(()) => {}
            Err(err)
                if !ctl_failure_is_fatal(self.shutting_down, self.scheduler_stopping(), &err) => {}
            Err(err) => self.ctl_fail(&err),
        }
    }

    /// Dev prototype (#614): sends one line a view printed to the scheduler, for
    /// its dev error page. Best effort: a line that finds no room within 20 ms is
    /// dropped, so a slow scheduler can never stall init's read path. Only a dev
    /// boot calls this.
    pub(super) fn send_dev_output(&mut self, pid: u32, stream: u32, line: &str) {
        let line = match self.dev.as_ref() {
            Some(dev) => dev.redact(line),
            None => line.to_string(),
        };
        let line: String = line.chars().take(512).collect();
        let mut bytes = Vec::new();
        if self
            .limits
            .encode(
                &Frame::Ctl(Ctl::Output { pid, stream, line }),
                0,
                &mut bytes,
            )
            .is_err()
        {
            return;
        }
        let Some(ctl) = self.ctl.as_ref().map(AsFd::as_fd) else {
            return;
        };
        let _ = write_ctl(ctl, &bytes, Deadline::after(Duration::from_millis(20)));
    }

    /// Sends `SPAWNED`, with the scheduler's end of the new `view.chan`
    /// attached (§3).
    ///
    /// Fatal on any failure, except a scheduler that closed the channel after
    /// `SIGTERM` had begun (§1.1), and waited for the same way as
    /// [`Supervisor::send_ctl`]. A view whose `SPAWNED` never arrives must not
    /// outlive init: the child's `PR_SET_PDEATHSIG` is what makes that true,
    /// and init does not get past this point anyway.
    pub(super) fn send_spawned(&mut self, bytes: &[u8], fd: BorrowedFd<'_>) {
        let deadline = Deadline::after(SEND_CTL_TIMEOUT);
        loop {
            // Re-read per turn: a `fail` below must not hold the channel's borrow.
            let Some(ctl) = self.ctl.as_ref().map(AsFd::as_fd) else {
                self.fail("ctl.chan is closed; SPAWNED cannot be sent");
            };
            match send_with_fd(ctl, bytes, fd) {
                Ok(written) if written == bytes.len() => return,
                Ok(_) => self.fail("SPAWNED was written short"),
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    if let Err(wedged) = wait_for_room(ctl, deadline) {
                        self.ctl_fail(&wedged);
                    }
                }
                // A SPAWN that raced the `SIGTERM` still gets its view, which
                // `Terminate` kills; a scheduler that closed the channel cannot
                // take the `SPAWNED` it is owed, and that is not a reason to
                // fail the clean exit the signal asked for (§1.1).
                Err(err) if self.shutting_down && err.raw_os_error().is_some_and(ctl_peer_gone) => {
                    return;
                }
                Err(err) => self.fail(&format!("ctl.chan: {err}")),
            }
        }
    }

    /// Ends init over a failed `ctl.chan` write (§8).
    fn ctl_fail(&mut self, error: &CtlWriteError) -> ! {
        match error {
            CtlWriteError::Write(err) => self.fail(&format!("ctl.chan: {err}")),
            CtlWriteError::Wedged(reason) => self.fail(&format!("ctl.chan: {reason}")),
        }
    }
}

/// Writes `bytes` to `ctl`, waiting out a full pipe for at most `deadline`.
///
/// `ctl` is non-blocking ([`Supervisor::new`]), so this loops rather than
/// blocking: `EAGAIN` means the scheduler has not read yet, and the deadline is
/// the only thing that ends the wait. `Ok(0)` is "nothing more to write", as it
/// has always been. Whether a returned error ends the boot is
/// [`ctl_failure_is_fatal`]'s decision, not this function's.
fn write_ctl(fd: BorrowedFd<'_>, bytes: &[u8], deadline: Deadline) -> Result<(), CtlWriteError> {
    let mut written = 0;
    while written < bytes.len() {
        match rustix::io::write(fd, &bytes[written..]) {
            Ok(0) => return Ok(()),
            Ok(count) => written += count,
            Err(rustix::io::Errno::INTR) => {}
            Err(rustix::io::Errno::AGAIN) => wait_for_room(fd, deadline)?,
            Err(err) => return Err(CtlWriteError::Write(err)),
        }
    }
    Ok(())
}

/// Waits until `fd` takes a write, or reports the scheduler wedged.
///
/// A scheduler that stopped reading is a dead scheduler: waiting for it forever
/// would wedge init, and init is the one process in the container that must
/// never wedge (§8). Shared by both writers on `ctl.chan`.
fn wait_for_room(fd: BorrowedFd<'_>, deadline: Deadline) -> Result<(), CtlWriteError> {
    if deadline.expired() {
        return Err(CtlWriteError::Wedged(
            "the scheduler stopped reading; treating it as dead".to_string(),
        ));
    }
    match wait_writable(fd, deadline.left()) {
        Ok(_) => Ok(()),
        Err(err) => Err(CtlWriteError::Wedged(err.to_string())),
    }
}

/// Whether a failed `ctl.chan` write ends the boot.
///
/// The order of the two rules is the whole point:
///
/// * Once `SIGTERM`/`SIGINT` has begun, the scheduler may be gone already: a
///   view reaped during the drain still owes it an `EXITED`, and a `SPAWN` that
///   raced the signal still owes it a `SPAWNED`. Nothing can act on either
///   message any more, so a peer that closed the channel is the closed-fd arm by
///   another name (`self.ctl == None`) — best effort, and never a reason to turn
///   a clean shutdown into exit `1` (§1.1, finding F4).
/// * Everything else stays fatal, exactly as before. Before shutdown a gone
///   peer *is* a dead scheduler init must not pretend is alive, and a scheduler
///   that took nothing for [`SEND_CTL_TIMEOUT`] is treated as dead whenever it
///   happens: that budget is what keeps init from wedging with it (§8).
fn ctl_failure_is_fatal(shutting_down: bool, stopping: bool, error: &CtlWriteError) -> bool {
    !((shutting_down || stopping) && error.peer_gone())
}

/// Whether `raw` errno says the scheduler's end of `ctl.chan` is gone.
///
/// `EPIPE` is what a closed peer gives the next write; `ECONNRESET` is what a
/// socket the peer tore down gives, on a write *and* on a read: a scheduler
/// that exits while messages are still queued for it makes the next read reset
/// instead of returning end-of-file. Both mean the same thing to init: nothing
/// can read this channel or write to it any more.
fn ctl_peer_gone(raw: i32) -> bool {
    raw == libc::EPIPE || raw == libc::ECONNRESET
}

/// Whether a failed `ctl.chan` read says the scheduler's end is gone.
///
/// The reset case is the one that does not look like end-of-file, so it is
/// named here rather than folded into the fatal arm of [`Supervisor::read_ctl`].
pub(super) fn ctl_read_lost_peer(err: &std::io::Error) -> bool {
    err.raw_os_error().is_some_and(ctl_peer_gone)
}
