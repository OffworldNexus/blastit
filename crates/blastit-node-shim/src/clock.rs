//! The calling thread's CPU clock: the one reading per-flow accounting is built on
//! (ADR-0018 point 7).
//!
//! `CLOCK_THREAD_CPUTIME_ID` counts only the thread that asks, so a flow is charged
//! for the CPU its own thread spent and never for another thread's work. The read is
//! one syscall with no state, no thread and no descriptor.

use rustix::time::{ClockId, clock_gettime};

/// The calling thread's CPU time in nanoseconds since the thread started.
///
/// # Errors
///
/// A reading the kernel gave that cannot be a time: a negative second, or a
/// count that overflows `u64`.
pub fn thread_cpu_ns() -> Result<u64, String> {
    let spec = clock_gettime(ClockId::ThreadCPUTime);
    let seconds = u64::try_from(spec.tv_sec)
        .map_err(|_| "the thread CPU clock gave a negative time".to_owned())?;
    let nanos = u64::try_from(spec.tv_nsec)
        .map_err(|_| "the thread CPU clock gave a negative time".to_owned())?;
    seconds
        .checked_mul(1_000_000_000)
        .and_then(|whole| whole.checked_add(nanos))
        .ok_or_else(|| "the thread CPU clock overflows u64 nanoseconds".to_owned())
}
