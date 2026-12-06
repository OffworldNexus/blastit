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

/// A reading as the `Number` JavaScript holds: the nearest `f64`, and never an error.
///
/// Exact up to `2^53 - 1` ns, about 104 days of CPU on one thread. Past that a reading
/// is rounded to the `f64` spacing there: 2 ns at 2^53, and 2048 ns (about 2 µs) at
/// 2^63, about 292 years. Each reading is off by at most half its spacing, so a delta of
/// two readings is off by at most one spacing: about 2 µs even at 2^63. A delta is what
/// `COST` carries, and `encodeCost` still refuses anything a `Number` cannot hold exactly.
#[must_use]
pub fn as_number(ns: u64) -> f64 {
    ns as f64
}

#[cfg(test)]
mod tests {
    use super::as_number;

    #[test]
    fn a_reading_up_to_two_to_the_53_minus_one_is_exact() {
        let largest_exact = (1_u64 << 53) - 1;
        assert_eq!(as_number(0) as u64, 0);
        assert_eq!(as_number(largest_exact) as u64, largest_exact);
    }

    #[test]
    fn a_reading_past_that_rounds_and_never_fails() {
        // 2^53 + 1 lies halfway between 2^53 and 2^53 + 2, and rounds to the even 2^53.
        assert_eq!(as_number((1_u64 << 53) + 1) as u64, 1_u64 << 53);
        assert!(as_number(u64::MAX).is_finite());
    }

    #[test]
    fn a_reading_at_two_to_the_63_is_off_by_at_most_half_a_spacing() {
        // The spacing at 2^63 is 2^11 ns, so the rounding error is at most 1024 ns.
        let reading = (1_u64 << 63) + 1000;
        let back = as_number(reading) as u64;
        assert!(back.abs_diff(reading) <= 1024, "{back} for {reading}");
    }
}
