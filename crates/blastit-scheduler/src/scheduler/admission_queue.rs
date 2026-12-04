//! The admission queue: plain FIFO (§2.4), or the fair queue (D5).

use std::collections::BTreeSet;

use super::*;

/// The admission queue: plain FIFO (§2.4), or the fair queue (D5).
///
/// Both hold the stream ids of the requests that are waiting for a worker
/// slot; only the order they hand them back differs.
pub(super) enum Admission {
    /// §2.4's bounded FIFO, in arrival order.
    Fifo(VecDeque<u32>),
    /// The two-level fair queue, in surplus round-robin order.
    Fair(Box<FairQueue>),
}

impl Admission {
    /// The queue the configuration asks for.
    pub(super) fn new(fair_queuing: bool, cfg: crate::config::FairConfig) -> Self {
        if fair_queuing {
            Self::Fair(Box::new(FairQueue::new(cfg)))
        } else {
            Self::Fifo(VecDeque::new())
        }
    }

    /// The fair queue, when the configuration asked for one.
    pub(super) fn fair(&self) -> Option<&FairQueue> {
        match self {
            Self::Fifo(_) => None,
            Self::Fair(queue) => Some(queue),
        }
    }

    /// The fair queue, when the configuration asked for one.
    pub(super) fn fair_mut(&mut self) -> Option<&mut FairQueue> {
        match self {
            Self::Fifo(_) => None,
            Self::Fair(queue) => Some(queue),
        }
    }

    /// Whether fair queuing is on.
    pub(super) fn is_fair(&self) -> bool {
        self.fair().is_some()
    }

    /// The flow of a new request, counting it as admitted (D5).
    ///
    /// A FIFO queue has no flows, so this is `None` there and the caller
    /// carries nothing it will not need.
    ///
    /// The head has not been decoded (see [`Scheduler::begin_raw`]), so the
    /// flow is resolved from the payload's borrowed headers; `fair.rs` shares
    /// one reader between this and the decoded form the tests use, so the key
    /// cannot differ between the two.
    ///
    /// `now` is the scheduler's clock, converted once: the queue stamps
    /// `last_active` from the same clock its eviction rules read, so an idle
    /// flow's debt ages against the clock the scheduler actually uses (a paused
    /// one in a test, the wall clock in production) instead of against
    /// [`std::time::Instant::now`] behind its back.
    pub(super) fn resolve_view(
        &mut self,
        peer: &str,
        head: &ReqHeadView<'_>,
        now: Instant,
    ) -> Option<FlowRef> {
        self.fair_mut()
            .map(|queue| queue.resolve_view(peer, head, now.into_std()))
    }

    /// Queue a request that is waiting for `route`.
    pub(super) fn push(&mut self, stream_id: u32, route: u32, flow: Option<FlowRef>, now: Instant) {
        match self {
            Self::Fifo(queue) => queue.push_back(stream_id),
            Self::Fair(queue) => queue.push(
                stream_id,
                route,
                flow.unwrap_or_else(FairQueue::overflow_flow),
                now.into_std(),
            ),
        }
    }

    /// Forget a request: it was dispatched, timed out, or was cancelled.
    ///
    /// Idempotent: a stream id that is not queued is not an error.
    pub(super) fn remove(&mut self, stream_id: u32) {
        match self {
            Self::Fifo(queue) => queue.retain(|queued| *queued != stream_id),
            Self::Fair(queue) => queue.remove(stream_id),
        }
    }

    /// Whether a request is still waiting.
    pub(super) fn contains(&self, stream_id: u32) -> bool {
        match self {
            Self::Fifo(queue) => queue.contains(&stream_id),
            Self::Fair(queue) => queue.contains(stream_id),
        }
    }

    /// How many requests are waiting.
    pub(super) fn len(&self) -> usize {
        match self {
            Self::Fifo(queue) => queue.len(),
            Self::Fair(queue) => queue.len(),
        }
    }

    /// Whether nothing is waiting.
    pub(super) fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Every waiting request, in no particular order.
    ///
    /// The queue timeouts and the shutdown check walk all of them, so the
    /// order they come back in does not matter.
    pub(super) fn ids(&self) -> Vec<u32> {
        match self {
            Self::Fifo(queue) => queue.iter().copied().collect(),
            Self::Fair(queue) => queue.ids(),
        }
    }

    /// Every route that has something waiting (D5: empty for the FIFO, whose
    /// walk reads the routes off the requests themselves).
    pub(super) fn routes(&self) -> Vec<u32> {
        match self {
            Self::Fifo(_) => Vec::new(),
            Self::Fair(queue) => queue.routes(),
        }
    }

    /// Take the next request to dispatch, given the routes that can take one
    /// now (D5).
    pub(super) fn next(&mut self, ready: &BTreeSet<u32>) -> Option<u32> {
        self.fair_mut()?.next(ready)
    }

    /// Put back a request that was taken out of the fair order but could not
    /// be dispatched (D5). Only the fair walk requeues, so this is the fair
    /// queue's restore and nothing else.
    pub(super) fn restore(
        &mut self,
        stream_id: u32,
        route: u32,
        flow: Option<FlowRef>,
        now: Instant,
    ) {
        if let Some(queue) = self.fair_mut() {
            queue.restore(
                stream_id,
                route,
                flow.unwrap_or_else(FairQueue::overflow_flow),
                now.into_std(),
            );
        }
    }

    /// Charge a flow for a request (D5).
    pub(super) fn debit(&mut self, flow: &FlowRef, charged_ns: u64, now: Instant) {
        if let Some(queue) = self.fair_mut() {
            queue.debit(flow, Cost(charged_ns), now.into_std());
        }
    }

    /// Let a flow go once the request that held it is over (D5).
    pub(super) fn release_flow(&mut self, flow: FlowRef, now: Instant) {
        if let Some(queue) = self.fair_mut() {
            queue.release(flow, now.into_std());
        }
    }

    /// Collect the flows that may be collected now (D5).
    pub(super) fn gc(&mut self, now: Instant) {
        if let Some(queue) = self.fair_mut() {
            queue.gc(now.into_std());
        }
    }
}
