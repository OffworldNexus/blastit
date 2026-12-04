//! A shim that a forked child still holds open for writing.
//!
//! `execve` refuses a file while any descriptor open for writing names its
//! inode (`ETXTBSY`). The descriptor outlives the code that opened it when a
//! thread forks in that window: the child inherits it, and only the child's own
//! `exec` closes it. [`hold_shim_open`] reproduces that exactly: it writes the
//! shim, forks a child that keeps the descriptor, and closes the parent's copy,
//! so the shim stays busy until the child is released.
//!
//! Holders are serialised for their whole lifetime. Tests in one binary run on
//! parallel threads, and a fork from a second holder that lands while the first
//! holder's writer is still open would hand that writer to the second child,
//! keeping the first shim busy past any retry budget. The process-wide lock
//! below is taken before the shim is opened and released only when the
//! [`Holder`] is dropped, so no fork can happen inside another holder's window.
//! A test must therefore never hold two [`Holder`]s at once on one thread: the
//! second `hold_shim_open` would wait on the lock forever.

use std::fs::OpenOptions;
use std::io::Write;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use rustix::pipe::{PipeFlags, pipe_with};

/// Serialises every holder from opening its shim until it is dropped.
static HOLDING: Mutex<()> = Mutex::new(());

/// The forked child that keeps a shim busy. Dropping it releases the child and
/// reaps it, so a run that ends first never leaves a zombie behind.
pub struct Holder {
    pid: libc::pid_t,
    /// The write end of the release pipe: closing it wakes the child.
    release: Option<OwnedFd>,
    /// The holder lock. Declared last, so it is released after `drop` has
    /// killed and reaped the child.
    _serial: MutexGuard<'static, ()>,
}

/// Writes `body` as the executable `path`, then forks a child that holds the
/// shim's write descriptor until `hold` elapses (`Some`) or the returned
/// [`Holder`] is dropped (`None`).
///
/// Blocks while another [`Holder`] is alive (see the module docs).
///
/// The hold is the child's own wait, so a caller never sleeps to synchronise
/// with it: the test decides when the shim is released by dropping the holder.
pub fn hold_shim_open(path: &Path, body: &str, hold: Option<Duration>) -> Holder {
    let serial = HOLDING.lock().unwrap_or_else(PoisonError::into_inner);
    let mut writer = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o755)
        .open(path)
        .expect("open the shim for writing");
    writer.write_all(body.as_bytes()).expect("write the shim");
    let (read, write) = pipe_with(PipeFlags::CLOEXEC).expect("a release pipe");
    let timeout = hold.map_or(-1, |hold| {
        i32::try_from(hold.as_millis()).unwrap_or(i32::MAX)
    });
    // SAFETY: the child calls only `close`, `poll` and `_exit`, which are
    // async-signal-safe, and it never returns or runs a destructor, so the
    // inherited write descriptor stays open until `_exit`.
    let pid = unsafe { libc::fork() };
    assert!(pid >= 0, "fork the shim holder");
    if pid == 0 {
        // SAFETY: see above; `watch` is a valid `pollfd` for one descriptor.
        unsafe {
            libc::close(write.as_raw_fd());
            let mut watch = libc::pollfd {
                fd: read.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            libc::poll(&mut watch, 1, timeout);
            libc::_exit(0);
        }
    }
    drop(read);
    // The parent's copy goes now; from here the child alone keeps the shim busy.
    drop(writer);
    Holder {
        pid,
        release: Some(write),
        _serial: serial,
    }
}

impl Drop for Holder {
    fn drop(&mut self) {
        // Closing the write end wakes the child if it is still waiting, but a
        // sibling fork made later inherits that write end and keeps the pipe open
        // until it execs, so pipe EOF alone can leave this drop blocked. The kill
        // is what guarantees the child (and the descriptor it holds) is gone.
        drop(self.release.take());
        // SAFETY: `pid` is this holder's own child and is not reaped until the
        // `waitpid` below, so the number still names that child.
        unsafe { libc::kill(self.pid, libc::SIGKILL) };
        let mut status = 0;
        // SAFETY: `pid` is this holder's own child, reaped exactly once here.
        unsafe { libc::waitpid(self.pid, &mut status, 0) };
    }
}
