//! Per-view bookkeeping: each worker's record and its route's pool of them.

use super::*;

pub(super) use super::admission_queue::Admission;

/// One live view process of one route.
///
/// A route holds a pool of these ([`ViewSet`]): the pid init reported is the
/// identity, which is also how a replaced instance is told from its successor.
#[derive(Debug)]
pub(super) struct View {
    pub(super) key: ViewKey,
    /// The view sent `READY`; only then may it be dispatched to (§4).
    pub(super) ready: bool,
    /// `BLASTIT_VIEW_MAX_REQUESTS` is reached: dispatch nothing more to it.
    pub(super) stopping: bool,
    /// Request threads currently alive in this process (§2.4: the budget counts
    /// threads, and a thread lives until `DONE`).
    pub(super) inflight: u32,
    /// Requests ever dispatched to this process.
    pub(super) sent: u64,
    /// Next request id to hand out; ids are unique among in-flight requests.
    pub(super) next_request_id: u32,
    /// When the last in-flight request finished, for idle retirement.
    pub(super) idle_since: Option<Instant>,
    /// Last time this view was dispatched to, for the LRU cap.
    pub(super) last_used: u64,
    /// Frames towards this view, with its own writer task behind them.
    pub(super) out: Option<Outbound>,
    /// When init reported the process gone and the ordered `view.chan` has not
    /// reached [`ViewIn::Closed`] yet.
    ///
    /// The scheduler learns a process exited on `ctl.chan`, a different input
    /// from the frames the process itself wrote, so the two can arrive in
    /// either order. The frames are the answer: a view that writes
    /// `RESP_HEAD`/`RESP_END_COST`/`DONE` and then retires **by design** (a
    /// contained bailout, `blastit-view-php`) must be read before its requests are
    /// failed. Nothing new is dispatched to an exited view, and
    /// [`Scheduler::expire_exited_views`] bounds the wait.
    pub(super) exited: Option<Instant>,
    /// When the worker answered a request the scheduler still tracked with
    /// `DONE { Bailed }`, and the ordered `view.chan` has not closed yet.
    ///
    /// `Bailed` is the handler never returning — a contained `exit()`/`die()`/
    /// fatal — and the runtime retires the process after it (the PHP worker's
    /// `recycle`, `crates/blastit-view-php/src/worker.rs`). So the
    /// worker has just said it cannot serve another request, one `ctl.chan`
    /// report before [`View::exited`] arrives: without this, the pump between
    /// `DONE` and the close dispatches the queued head into a process that has
    /// already answered and is going away, and the close then bills that request
    /// `view_died`. Nothing new is dispatched to a retiring view; the close (or
    /// [`Scheduler::expire_exited_views`]) removes it and the route grows a
    /// replacement for the queue.
    pub(super) retiring: Option<Instant>,
    /// A reload arrived while this worker was busy: nothing new reaches it
    /// (`View::admits`), and [`Scheduler::retire_finished_views`] retires it
    /// with this reason as soon as its last request is `DONE` (§4.6).
    pub(super) stale: Option<RetireReason>,
    /// The `reload_epoch` current when this worker's `SPAWN` was sent: one
    /// whose birth predates the last reload holds the old code and is retired
    /// before it ever serves (§4.6).
    pub(super) spawned_epoch: u64,
}

impl View {
    /// Whether this worker may take a request now.
    ///
    /// Ready, below its route's per-process ceiling, not stopping, not stale
    /// (a reload invalidated it), not on its way out (`exited`, or `retiring`
    /// after a `DONE { Bailed }`), and with its channel open. It borrows
    /// nothing from the [`Scheduler`] but the cap, so the selection in
    /// [`Scheduler::reserve`] can filter over the pool and take one entry
    /// mutably afterwards.
    pub(super) fn admits(&self, per_process_cap: u32) -> bool {
        self.ready
            && !self.stopping
            && self.stale.is_none()
            && self.exited.is_none()
            && self.retiring.is_none()
            && self.inflight < per_process_cap
            && self.out.as_ref().is_some_and(Outbound::is_open)
    }

    /// When the worker became unable to serve, whichever report came first.
    ///
    /// Two signals say it is going away — init's `Ctl::Exited` and the
    /// worker's own `DONE { Bailed }` — on two different channels, so the
    /// earlier one is what [`Scheduler::expire_exited_views`] bounds.
    pub(super) fn leaving_at(&self) -> Option<Instant> {
        match (self.exited, self.retiring) {
            (Some(exited), Some(retiring)) => Some(exited.min(retiring)),
            (exited, retiring) => exited.or(retiring),
        }
    }

    /// The next free request id for this view.
    pub(super) fn allocate_request_id(&mut self) -> u32 {
        self.next_request_id = self.next_request_id.wrapping_add(1);
        if self.next_request_id == 0 {
            self.next_request_id = 1;
        }
        self.next_request_id
    }
}

/// Every worker of one route: the processes the scheduler dispatches into.
///
/// One route owns one of these, and only while it has a worker or a `SPAWN` in
/// flight ([`Scheduler::forget_if_idle`]). The membership is the whole point of
/// `ADR-0015`: a route's concurrency is its processes' ceilings, and the pool is
/// what lets a request-per-process provider serve two requests at once.
#[derive(Debug, Default)]
pub(super) struct ViewSet {
    /// One entry per worker init reported, by the pid it gave.
    pub(super) views: BTreeMap<u32, View>,
    /// The route's one outstanding `SPAWN`: the [`Scheduler::reload_epoch`] it
    /// was sent in, and when it stops being believable (§4.3's
    /// [`Scheduler::expire_spawns`]).
    pub(super) spawning: Option<(u64, Instant)>,
    /// Workers forked but not yet `READY`: they already hold a heap copy, which
    /// is why growth waits for them before the first memory measurement.
    pub(super) pending_ready: u32,
}

impl ViewSet {
    /// Workers plus the fork already promised; a `SPAWNED` worker is already in
    /// `views`, so nothing is counted twice.
    pub(super) fn len(&self) -> u32 {
        u32::try_from(self.views.len())
            .unwrap_or(u32::MAX)
            .saturating_add(u32::from(self.spawning.is_some()))
    }

    /// Whether this route holds no worker and owes no fork.
    pub(super) fn is_empty(&self) -> bool {
        self.views.is_empty() && self.spawning.is_none()
    }
}
