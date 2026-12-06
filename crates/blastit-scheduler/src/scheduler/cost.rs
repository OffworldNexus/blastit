//! What a view's CPU is charged for (ADR-0018 point 7, ARCHITECTURE.md §2.4).
//!
//! A view reports the CPU its request spent as `COST` frames, one before each
//! send, and the scheduler debits the flow as each one arrives. The request's
//! close debits whatever its end report adds on top of those. Wall time is
//! a debit only while the kernel can say what the view spent: a thread that
//! waits on I/O spends no CPU, so it costs nothing either way.
//!
//! The view's report is not the whole story either. Every close also reads the
//! view's **kernel total**: the CPU of its process, `utime + stime + cutime +
//! cstime` from `/proc/<pid>/stat` (ADR-0018 point 7). The close does not pay it.
//! What the total exceeds what the view's flows have already paid is the view's
//! **unowned** budget `U` (`unowned.rs`): CPU no client asked for, which only
//! recycles the view when it stays past the cap while the view is idle. So a first
//! request on a cold view is not billed the start-up CPU its process spent before
//! it, and a view that under-reports costs only itself.
//!
//! Two closes pay the remainder instead, because `U` cannot hold it: a request a
//! view bailed out of (the view is retired right after it), and a close whose
//! total cannot be trusted. The second is when the process is gone, `/proc` is
//! unreadable, or its start time changed since the view became ready (the pid now
//! names another process). That close fails closed to the wall time its request
//! was in flight (`R19`).

use super::*;

/// What the scheduler keeps about one view process's CPU (ADR-0018 point 7).
#[derive(Debug, Default)]
pub(super) struct ViewCpu {
    /// Every nanosecond of CPU debited to the view's flows so far, `COST`
    /// frames and closes alike.
    pub(super) paid: u64,
    /// The process's `starttime` when the view became ready. The kernel total is only
    /// trusted while the pid still names that process; `None` means it could
    /// not be read then, and the kernel total is never trusted.
    pub(super) started: Option<u64>,
    /// The idle period (the view's `idle_since`) whose unowned CPU was read at its
    /// debt TTL, so each idle period is read once ([`Scheduler::expire_unowned`]).
    pub(super) unowned_checked: Option<Instant>,
}

impl Scheduler {
    /// Records the identity of view `key`'s process, once it is ready.
    pub(super) fn remember_view_identity(&mut self, key: ViewKey) {
        let started = blastit_sys::process_cpu(key.pid)
            .ok()
            .map(|cpu| cpu.start_ticks);
        self.view_cpu.entry(key).or_default().started = started;
    }

    /// The view's kernel total: its process's CPU total, read now.
    ///
    /// `None` when the total cannot be trusted to be this view's process: the
    /// process is gone or unreadable, or its start time differs from the one
    /// recorded when it became ready (the pid was reaped and handed to another
    /// process). The caller then fails closed to the wall time observed.
    pub(super) fn kernel_total(&self, key: ViewKey) -> Option<u64> {
        let started = self.view_cpu.get(&key)?.started?;
        let now = blastit_sys::process_cpu(key.pid).ok()?;
        (now.start_ticks == started).then_some(now.cpu_ns)
    }
}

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

/// What a request's close debits from its flow, once the view's kernel total is
/// known (ADR-0018 point 7, `R19`), in nanoseconds.
///
/// `paid` is every nanosecond already debited to the view's flows, and `kernel`
/// is the view process's CPU total as read now, or `None` when `/proc` could not
/// give it. A normal close debits `report` only: what the request's own end
/// report adds ([`closing_cpu_ns`]), or nothing. The kernel total is not the
/// flow's to pay. What it exceeds `paid` by stays in the view's unowned budget
/// `U` (`unowned.rs`), which only recycles the view. So a first request on a cold
/// view is not billed its start-up CPU, and a view that under-reports costs only
/// itself.
///
/// Two closes keep the remainder, because `U` cannot hold it:
///
/// * a bailed-out request (`failed`, whose report is `0`): the view is retired
///   right after it, so the flow pays `kernel − paid` now;
/// * a close whose total is unknown: it fails closed to the wall time the request
///   was in flight, less what its `COST` frames debited (`R19`).
pub(super) fn kernel_closing_ns(closing: &Closing, paid: u64, kernel: Option<u64>) -> u64 {
    match kernel {
        Some(total) if closing.failed => total.saturating_sub(paid),
        Some(_) => closing_cpu_ns(closing),
        // The wall-time ceiling (`R19`): the report is never above it.
        None => closing.observed.saturating_sub(closing.streamed),
    }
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
        let cpu = self.view_cpu.entry(key).or_default();
        cpu.paid = cpu.paid.saturating_add(delta);
        if let Some(flow) = flow {
            self.queue.debit(&flow, delta, Instant::now());
        }
        Ok(())
    }
}
