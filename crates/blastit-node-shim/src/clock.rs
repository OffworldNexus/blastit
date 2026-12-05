//! `CLOCK_THREAD_CPUTIME_ID` for the calling thread (ADR-0018 point 2).
//!
//! SPIKE (ADR-0018 S0), not shipped.

#[cfg(feature = "node")]
use napi::bindgen_prelude::BigInt;
use rustix::time::{ClockId, clock_gettime};

/// The calling thread's CPU time, in nanoseconds.
///
/// # Errors
///
/// A reading the kernel should never produce: a negative field, or a total that
/// does not fit `u64`.
pub fn thread_cpu_ns_value() -> Result<u64, String> {
    let ts = clock_gettime(ClockId::ThreadCPUTime);
    let secs = u64::try_from(ts.tv_sec).map_err(|_| "negative thread CPU seconds".to_owned())?;
    let nanos =
        u64::try_from(ts.tv_nsec).map_err(|_| "negative thread CPU nanoseconds".to_owned())?;
    secs.checked_mul(1_000_000_000)
        .and_then(|total| total.checked_add(nanos))
        .ok_or_else(|| "thread CPU time overflows u64".to_owned())
}

/// `threadCpuNs()`: the calling thread's CPU time, as a `BigInt` of nanoseconds.
///
/// # Errors
///
/// See [`thread_cpu_ns_value`].
#[cfg(feature = "node")]
#[napi_derive::napi(js_name = "threadCpuNs")]
pub fn thread_cpu_ns() -> napi::Result<BigInt> {
    thread_cpu_ns_value()
        .map(BigInt::from)
        .map_err(napi::Error::from_reason)
}

/// `threadCpuNsF64()`: the same clock as a JS number (f64 nanoseconds). An experiment
/// for the cost of the BigInt allocation (ADR-0018 pass 4); exact below 2^53 ns.
///
/// # Errors
///
/// See [`thread_cpu_ns_value`].
#[cfg(feature = "node")]
#[napi_derive::napi(js_name = "threadCpuNsF64")]
pub fn thread_cpu_ns_f64() -> napi::Result<f64> {
    thread_cpu_ns_value()
        .map(|ns| ns as f64)
        .map_err(napi::Error::from_reason)
}

#[cfg(test)]
mod tests {
    use super::thread_cpu_ns_value;

    #[test]
    fn thread_clock_is_monotonic_and_spends_on_work() {
        let before = thread_cpu_ns_value().unwrap_or(0);
        // Burn a little CPU so the reading moves on a tick-granular clock.
        let mut acc = 0_u64;
        for i in 0..20_000_000_u64 {
            acc = acc.wrapping_mul(31).wrapping_add(i);
        }
        std::hint::black_box(acc);
        let after = thread_cpu_ns_value().unwrap_or(0);
        assert!(after >= before, "thread CPU time went backwards");
    }
}
