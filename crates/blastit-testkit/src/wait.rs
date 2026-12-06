//! Bounded polling for a condition that another process or thread makes true
//! (ADR-0019 point 2).
//!
//! Every wait here has a deadline and names what it waited for. Between two
//! probes it sleeps 10 ms, so a busy host costs a few hundred cheap reads, not
//! a spin.

use std::thread;
use std::time::{Duration, Instant};

/// The bound of a wait on a real condition (a process finishing, a line
/// appearing) on a busy host: 120 s, the deadline the scheduler suites settled on
/// (#414). A wait that needs less says why, next to the wait.
pub const PATIENCE: Duration = Duration::from_secs(120);

/// How long [`until`] sleeps between two probes.
const STEP: Duration = Duration::from_millis(10);

/// Calls `probe` until it returns `Ok`, and returns that value.
///
/// The first probe runs at once. Once `within` has passed, this panics and names
/// `what` and the `Err` text of the last probe, which says where the condition
/// stood when the deadline came.
pub fn until<T>(within: Duration, what: &str, mut probe: impl FnMut() -> Result<T, String>) -> T {
    let deadline = Instant::now() + within;
    loop {
        let last = match probe() {
            Ok(value) => return value,
            Err(text) => text,
        };
        if Instant::now() >= deadline {
            panic!("{what} did not happen within {within:?}: {last}");
        }
        thread::sleep(STEP);
    }
}
