//! The fair queue: the request table, the dispatch order, and enqueue/dequeue.

use std::collections::hash_map::RandomState;
use std::collections::{BTreeSet, HashMap};
use std::time::Instant;

use super::flow::{InnerFlow, OuterBacklog, OuterFlow, touch_root};
use super::key::{FlowRef, OuterKey};
use crate::config::FairConfig;

/// What one queued request is waiting as.
struct Entry {
    /// The route it must be dispatched to.
    route: u32,
    /// Its flow.
    flow: FlowRef,
}

/// The request that goes next for one route, and what its flow has spent.
///
/// Two `used` numbers rather than one, because the order is two-level: a
/// caller deciding between routes compares `outer` first and `inner` second,
/// which is exactly what the route's own backlog does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NextFlow {
    /// The outer flow's virtual time.
    pub(crate) outer: u64,
    /// The inner flow's virtual time.
    pub(crate) inner: u64,
    /// The request itself.
    pub(crate) stream_id: u32,
}

/// The two-level fair queue (see the [fair module](crate::fair) documentation).
///
/// A `FairQueue` only decides *order*: which of the queued requests goes next.
/// Admission itself — the worker budget, the per-view cap, the queue size — is
/// the scheduler's, unchanged.
pub(crate) struct FairQueue {
    /// The queue's virtual time: the largest `used` it has dispatched.
    pub(super) v: u64,
    /// The outer flows, bounded by `BLASTIT_FQ_OUTER_MAX`.
    pub(super) outers: HashMap<OuterKey, OuterFlow>,
    /// Per route, the outer flows that have something to serve, by `used`.
    pub(super) root_backlog: HashMap<u32, OuterBacklog>,
    /// Every waiting request, and what it is waiting for.
    entries: HashMap<u32, Entry>,
    /// The overflow outer flow, once one has been handed out.
    pub(super) overflow_outer: Option<OuterKey>,
    /// How many inner flows exist, across every outer flow.
    pub(super) inner_count: usize,
    pub(super) cfg: FairConfig,
    /// Per-process random: the inner keys cannot be precomputed outside.
    pub(super) hasher: RandomState,
}

impl FairQueue {
    /// An empty queue with this configuration.
    pub(crate) fn new(cfg: FairConfig) -> Self {
        Self {
            v: 0,
            outers: HashMap::new(),
            root_backlog: HashMap::new(),
            entries: HashMap::new(),
            overflow_outer: None,
            inner_count: 0,
            cfg,
            hasher: RandomState::new(),
        }
    }

    /// How many requests are waiting.
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether `stream_id` is waiting.
    pub(crate) fn contains(&self, stream_id: u32) -> bool {
        self.entries.contains_key(&stream_id)
    }

    /// Whether any request of `route` is waiting.
    ///
    /// The LRU view cap asks this before retiring a process (§8 Sizing): a view
    /// that would answer a queued request is not a replacement's victim.
    pub(crate) fn waiting_for_route(&self, route: u32) -> bool {
        self.entries.values().any(|entry| entry.route == route)
    }

    /// Every route that has something waiting.
    pub(crate) fn routes(&self) -> Vec<u32> {
        self.entries
            .values()
            .map(|entry| entry.route)
            .collect::<BTreeSet<u32>>()
            .into_iter()
            .collect()
    }

    /// Every waiting request, in no particular order: queue timeouts and
    /// shutdown look at the whole queue.
    pub(crate) fn ids(&self) -> Vec<u32> {
        self.entries.keys().copied().collect()
    }

    /// The flow of the request that goes next for `route` — the two-level
    /// "lowest `used` first" choice.
    ///
    /// Both levels are reported, because both are what the order is made of:
    /// the outer flow's `used` is the client's budget, the inner flow's is the
    /// one behind NAT, and the route's own backlog compares them in that order
    /// (`OuterBacklog`, then `InnerBacklog`), so a caller comparing candidates
    /// across routes uses the same key.
    pub(crate) fn peek(&self, route: u32) -> Option<NextFlow> {
        let (outer_used, outer_key) = *self.root_backlog.get(&route)?.iter().next()?;
        let outer = self.outers.get(&outer_key)?;
        let (inner_used, inner_key) = *outer.backlog.get(&route)?.iter().next()?;
        let stream_id = *outer.inners.get(&inner_key)?.queues.get(&route)?.front()?;
        Some(NextFlow {
            outer: outer_used,
            inner: inner_used,
            stream_id,
        })
    }

    /// Take the next request for `route`, and move the queue's clock to it.
    pub(crate) fn pop(&mut self, route: u32) -> Option<u32> {
        let (outer_used, outer_key) = *self.root_backlog.get(&route)?.iter().next()?;
        self.v = self.v.max(outer_used);
        let outer = self.outers.get_mut(&outer_key)?;
        let (inner_used, inner_key) = *outer.backlog.get(&route)?.iter().next()?;
        outer.v = outer.v.max(inner_used);

        let stream_id = outer
            .inners
            .get_mut(&inner_key)?
            .queues
            .get_mut(&route)?
            .pop_front()?;
        let has_work = outer.touch(route, inner_key);
        let used = outer.used;
        touch_root(&mut self.root_backlog, route, outer_key, has_work, used);
        self.entries.remove(&stream_id);
        Some(stream_id)
    }

    /// Queue `stream_id`, which is waiting for `route` in `flow`.
    ///
    /// `now` is the caller's clock, the same one [`FairQueue::debit`],
    /// [`FairQueue::release`] and [`FairQueue::gc`] are given: what is stamped
    /// here is what those rules compare against.
    pub(crate) fn push(&mut self, stream_id: u32, route: u32, flow: FlowRef, now: Instant) {
        let FlowRef { outer, inner } = flow;
        let v = self.v;
        let burst = self.cfg.burst_ns();

        let outer_flow = self
            .outers
            .entry(outer)
            .or_insert_with(|| OuterFlow::new(v, burst));
        outer_flow.last_active = now;
        let outer_backlogged = outer_flow.backlog.contains_key(&route);
        let outer_v = outer_flow.v;

        // The inner flow's own clock catches up with its outer's when it has
        // no work for this route: a client that comes back after being quiet
        // starts from where the queue is, less one burst.
        if let Some(inner_flow) = outer_flow.inners.get_mut(&inner)
            && !inner_flow.has_work(route)
        {
            inner_flow.used = inner_flow.used.max(outer_v.saturating_sub(burst));
        }
        let inner_flow = outer_flow
            .inners
            .entry(inner)
            .or_insert_with(|| InnerFlow::new(outer_v, burst));
        inner_flow.last_active = now;
        inner_flow
            .queues
            .entry(route)
            .or_default()
            .push_back(stream_id);
        outer_flow.touch(route, inner);

        // Same at the outer level: it only falls back to the queue's clock
        // when it was not already serving this route.
        if !outer_backlogged {
            outer_flow.used = outer_flow.used.max(v.saturating_sub(burst));
            let has_work = outer_flow.backlog.contains_key(&route);
            let used = outer_flow.used;
            touch_root(&mut self.root_backlog, route, outer, has_work, used);
        }

        self.entries.insert(stream_id, Entry { route, flow });
    }

    /// Forget a queued request: it timed out, was cancelled, or was dispatched.
    ///
    /// Idempotent, and cheap when the request is not queued at all.
    pub(crate) fn remove(&mut self, stream_id: u32) {
        let Some(entry) = self.entries.remove(&stream_id) else {
            return;
        };
        let route = entry.route;
        let FlowRef { outer, inner } = entry.flow;
        let Some(outer_flow) = self.outers.get_mut(&outer) else {
            return;
        };
        if let Some(queue) = outer_flow
            .inners
            .get_mut(&inner)
            .and_then(|inner_flow| inner_flow.queues.get_mut(&route))
        {
            queue.retain(|queued| *queued != stream_id);
            if queue.is_empty()
                && let Some(inner_flow) = outer_flow.inners.get_mut(&inner)
            {
                inner_flow.queues.remove(&route);
            }
        }
        let has_work = outer_flow.touch(route, inner);
        let used = outer_flow.used;
        touch_root(&mut self.root_backlog, route, outer, has_work, used);
    }
}
