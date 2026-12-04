//! The retry for an `exec` the kernel refuses with `ETXTBSY`.
//!
//! A file is busy while some file description on its inode is open for writing:
//! the thread that wrote it, or a sibling's `fork` made while it was open, which
//! keeps that descriptor until the child execs (close-on-exec only applies at
//! `exec`). Such a descriptor normally releases within a few milliseconds, so a
//! short wait lets the `exec` succeed. That is not a guarantee: a busy file that
//! outlasts the budget is returned as the error it is.

use std::io;
use std::time::{Duration, Instant};

/// How long one `exec` is retried while the kernel refuses it with `ETXTBSY`:
/// about 250 ms per candidate. Two busy candidates in a row can therefore wait
/// about 500 ms in total.
const BUSY_BUDGET: Duration = Duration::from_millis(250);

/// The pause between two `ETXTBSY` attempts (the same 5 ms as the PHP toolchain's
/// `SPAWN_RETRY_DELAY`, which waits out the same fork window).
const BUSY_STEP: Duration = Duration::from_millis(5);

/// Runs `exec` again while it is refused with `ETXTBSY`, for at most
/// [`BUSY_BUDGET`] of wall-clock time per call.
///
/// A refused `execve` ran nothing, so the retry is safe. Any other error, and a
/// file still busy when the budget is spent, is returned unchanged: the caller
/// then prints its usual warning and falls back.
pub(super) fn retry_while_busy(mut exec: impl FnMut() -> io::Error) -> io::Error {
    let deadline = Instant::now() + BUSY_BUDGET;
    loop {
        let err = exec();
        if err.kind() != io::ErrorKind::ExecutableFileBusy || Instant::now() >= deadline {
            return err;
        }
        std::thread::sleep(BUSY_STEP);
    }
}
