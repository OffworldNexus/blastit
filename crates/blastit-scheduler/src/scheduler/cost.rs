//! What a view's CPU is charged for (ADR-0018 point 7, ARCHITECTURE.md §2.4).
//!
//! A view reports the CPU its request spent as `COST` frames, one before each
//! send, and the scheduler debits the flow as each one arrives. The request's
//! close debits whatever its end report adds on top of those. Wall time is
//! never a debit: a thread that waits on I/O spends no CPU, so it is charged
//! none.

use super::*;

/// The facts a request's close is charged from (see [`closing_cpu_ns`]).
pub(super) struct Closing {
    /// The CPU the view reported for the whole request, in its end frame.
    pub(super) reported: Option<u64>,
    /// Dispatch to completion, in nanoseconds: the most CPU a thread can have
    /// spent on the request, since a thread spends no more than its wall time.
    pub(super) observed: u64,
    /// The CPU this request's `COST` frames already debited.
    pub(super) streamed: u64,
    /// A view bailed out of a `5xx` it had answered ([`answered_a_bailout`]).
    pub(super) failed: bool,
}

/// The CPU to debit when a request closes, in nanoseconds.
///
/// The end report is untrusted, so it is capped by the wall time the request
/// took, and the CPU its `COST` frames already debited is subtracted: a report
/// below that adds nothing, and nothing is refunded. A request with no report,
/// a view with no thread clock, and a bailout (whose report is not believed at
/// all) close with no further CPU.
pub(super) fn closing_cpu_ns(closing: &Closing) -> u64 {
    if closing.failed {
        return 0;
    }
    closing.reported.map_or(0, |reported| {
        reported
            .min(closing.observed)
            .saturating_sub(closing.streamed)
    })
}

/// The wall time `request` has been in flight at `now`, in nanoseconds: from its
/// dispatch to `now`, and `0` before it was dispatched.
///
/// This is the one ceiling both charges are capped by: a thread cannot spend
/// more CPU than the wall time it has had.
pub(super) fn in_flight_ns(request: &Request, now: Instant) -> u64 {
    request
        .dispatched_at
        .map(|since| nanos(now.duration_since(since)))
        .unwrap_or(0)
}

impl Scheduler {
    /// `COST` from a view: the CPU its request's thread spent since its previous
    /// send, debited to the request's flow now.
    ///
    /// The value is untrusted, so it is capped by the wall time the stream has
    /// been in flight, less what its earlier `COST` frames already debited: a
    /// thread cannot have spent more CPU than the wall time it has had. A `COST`
    /// is never forwarded to the client. One that arrives after the response
    /// ended, or for a stream the view does not own, charges nothing.
    pub(super) fn view_cost(
        &mut self,
        key: ViewKey,
        id: u32,
        cpu_ns: u64,
    ) -> Result<(), SchedulerError> {
        let Some(&stream_id) = self.dispatch.get(&(key, id)) else {
            self.dropped += 1;
            return Ok(());
        };
        let Some(request) = self.requests.get(&stream_id) else {
            return Ok(());
        };
        if request.complete || request.charged {
            return Ok(());
        }
        let in_flight = in_flight_ns(request, Instant::now());
        let delta = cpu_ns.min(in_flight.saturating_sub(request.streamed_cpu_ns));
        if delta == 0 {
            return Ok(());
        }
        let flow = request.flow;
        if let Some(request) = self.requests.get_mut(&stream_id) {
            request.streamed_cpu_ns = request.streamed_cpu_ns.saturating_add(delta);
        }
        if let Some(flow) = flow {
            self.queue.debit(&flow, delta, Instant::now());
        }
        Ok(())
    }
}
