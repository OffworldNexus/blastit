//! The CPU a view spends between two of its sends (ARCHITECTURE.md §2.4,
//! ADR-0018 point 7).
//!
//! A view reports what a flow spent as `COST` frames, one before each send, so
//! the scheduler debits the flow when the bytes go out. [`SendMeter`] is the
//! part every view shares: it keeps the thread's CPU clock at its last send and
//! answers with what has been spent since. Reading the clock is the view's own
//! business (`time.thread_time_ns` in CPython, `CLOCK_THREAD_CPUTIME_ID` in the
//! PHP worker); a view that cannot read one passes `None` and sends no `COST`,
//! which the scheduler charges as no CPU at all.

use blastit_frame::Frame;

use crate::wire::{WriteError, Writer};

/// The thread CPU clock at a request's last send.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SendMeter {
    /// The reading at the previous send, or at the start of the request.
    last: Option<u64>,
}

impl SendMeter {
    /// A meter that starts at `start`, the clock reading when the request began:
    /// the CPU spent before the first send belongs to the request.
    pub const fn new(start: Option<u64>) -> Self {
        Self { last: start }
    }

    /// The CPU spent since the previous take, in nanoseconds, and moves the mark
    /// to `now`.
    ///
    /// `None` when the clock gave no reading, and when nothing was spent, since a
    /// zero `COST` says nothing and is not sent.
    pub fn take(&mut self, now: Option<u64>) -> Option<u64> {
        let now = now?;
        let spent = match self.last {
            Some(last) => now.saturating_sub(last),
            None => 0,
        };
        self.last = Some(now);
        (spent > 0).then_some(spent)
    }
}

/// Puts a `COST` frame for `cpu_ns` on stream `id`, when there is one.
///
/// Both views call this right before each send, with what [`SendMeter::take`]
/// returned, so the scheduler debits the flow at that send.
///
/// # Errors
///
/// The channel write failed; the caller decides what that means for its request.
pub fn write_cost(writer: &Writer, id: u32, cpu_ns: Option<u64>) -> Result<(), WriteError> {
    match cpu_ns {
        Some(cpu_ns) => writer.write_frame(&Frame::Cost { cpu_ns }, id),
        None => Ok(()),
    }
}
