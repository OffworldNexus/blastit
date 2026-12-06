//! `/proc/<pid>/stat` for the suites that watch a child process (ADR-0019 point 2).
//!
//! Linux only, as `/proc` is. A read that fails because the entry is gone is
//! `None`, never a panic, so a caller decides what a vanished process means.

use std::thread;
use std::time::{Duration, Instant};

/// How often [`wait_until_finished`] reads the state again.
const STEP: Duration = Duration::from_millis(10);

/// The fields of `/proc/<pid>/stat` after its parenthesised `comm`, starting at
/// the state letter (with its leading space), or `None` once the entry is gone.
///
/// `comm` may hold spaces and parentheses, so the split is at the *last* `)`.
pub fn stat(pid: u32) -> Option<String> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    Some(text.rsplit_once(')')?.1.to_owned())
}

/// The state letter of `pid`: `R` running, `S` sleeping, `D` disk wait, `Z`
/// exited and not yet reaped. `None` once the entry is gone.
pub fn state(pid: u32) -> Option<char> {
    stat(pid)?.trim_start().chars().next()
}

/// Waits up to `within` for the process `pid` to finish spending CPU, which is
/// when it is a zombie: its counters stay in `/proc` and nothing else changes
/// them.
///
/// A process that vanishes first has no counters left, so that panics at once,
/// naming the pid and the last state read. The same goes for the bound passing.
pub fn wait_until_finished(pid: u32, within: Duration) {
    let deadline = Instant::now() + within;
    let mut last = None;
    loop {
        match state(pid) {
            Some('Z') => return,
            Some(seen) => last = Some(seen),
            None => panic!("process {pid} vanished before it finished (last state {last:?})"),
        }
        assert!(
            Instant::now() < deadline,
            "process {pid} never finished within {within:?} (last state {last:?}: R running, S sleeping, D disk wait)"
        );
        thread::sleep(STEP);
    }
}
