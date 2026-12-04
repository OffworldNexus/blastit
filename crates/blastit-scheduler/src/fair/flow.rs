//! Per-level flow state: inner and outer flows, their backlogs, and the root
//! backlog that orders outer flows per route.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::time::Instant;

use super::key::OuterKey;

/// What one request cost the view process that served it, in nanoseconds.
///
/// The scheduler passes what it will charge, already clamped to the time it
/// observed itself: a view process is sandboxed and may be compromised, so its
/// number is untrusted (§2.4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Cost(pub(crate) u64);

/// The requests of one route, in arrival order.
type RouteQueue = VecDeque<u32>;
/// The inner flows with work for one route, ordered by their virtual time.
type InnerBacklog = BTreeSet<(u64, u64)>;
/// The outer flows with work for one route, ordered by their virtual time.
pub(super) type OuterBacklog = BTreeSet<(u64, OuterKey)>;

/// One client fingerprint inside one outer flow.
pub(super) struct InnerFlow {
    /// Virtual time: what this flow has been charged.
    pub(super) used: u64,
    /// Requests of this flow that are being served right now.
    pub(super) in_flight: u32,
    /// One queue per route this flow has work for.
    pub(super) queues: HashMap<u32, RouteQueue>,
    /// When this flow last had a request admitted or charged.
    pub(super) last_active: Instant,
}

impl InnerFlow {
    /// A flow that has used nothing yet, with one burst of credit.
    pub(super) fn new(v: u64, burst: u64) -> Self {
        Self {
            used: v.saturating_sub(burst),
            in_flight: 0,
            queues: HashMap::new(),
            last_active: Instant::now(),
        }
    }

    /// Whether this flow has nothing queued.
    pub(super) fn idle(&self) -> bool {
        self.queues.values().all(RouteQueue::is_empty)
    }

    /// Whether this flow has work for `route`.
    pub(super) fn has_work(&self, route: u32) -> bool {
        self.queues
            .get(&route)
            .is_some_and(|queue| !queue.is_empty())
    }
}

/// One IP prefix.
pub(super) struct OuterFlow {
    /// Virtual time: what this flow has been charged.
    pub(super) used: u64,
    /// The virtual time its inner flows are measured against.
    pub(super) v: u64,
    /// Requests of this flow that are being served right now.
    pub(super) in_flight: u32,
    /// The inner flows that exist, bounded by the configuration.
    pub(super) inners: HashMap<u64, InnerFlow>,
    /// Per route, the inner flows with work, ordered by `used`.
    pub(super) backlog: HashMap<u32, InnerBacklog>,
    /// When this flow last had a request admitted or charged.
    pub(super) last_active: Instant,
}

impl OuterFlow {
    /// A flow that has used nothing yet, with one burst of credit.
    pub(super) fn new(v: u64, burst: u64) -> Self {
        Self {
            used: v.saturating_sub(burst),
            v,
            in_flight: 0,
            inners: HashMap::new(),
            backlog: HashMap::new(),
            last_active: Instant::now(),
        }
    }

    /// Whether any route of this flow has something queued.
    pub(super) fn backlogged(&self) -> bool {
        !self.backlog.is_empty()
    }

    /// Make this outer flow's backlog for `route` match whether `inner` has
    /// work for it, and report whether the outer flow has any work there.
    ///
    /// Every mutation of a flow's queues ends in a call to this, which is what
    /// keeps the ordered sets exactly as large as the work they stand for.
    pub(super) fn touch(&mut self, route: u32, inner: u64) -> bool {
        let has_work = self.inners.get(&inner).is_some_and(|f| f.has_work(route));
        let used = self.inners.get(&inner).map_or(0, |f| f.used);
        let mut emptied = false;
        match self.backlog.get_mut(&route) {
            Some(set) => {
                set.retain(|(_, key)| *key != inner);
                if has_work {
                    set.insert((used, inner));
                }
                emptied = set.is_empty();
            }
            None => {
                if has_work {
                    self.backlog.entry(route).or_default().insert((used, inner));
                }
            }
        }
        if emptied {
            self.backlog.remove(&route);
        }
        self.backlog.contains_key(&route)
    }
}

/// Make the root backlog for `route` match whether `outer` has work for it.
pub(super) fn touch_root(
    root: &mut HashMap<u32, OuterBacklog>,
    route: u32,
    outer: OuterKey,
    has_work: bool,
    used: u64,
) {
    let mut emptied = false;
    match root.get_mut(&route) {
        Some(set) => {
            set.retain(|(_, key)| *key != outer);
            if has_work {
                set.insert((used, outer));
            }
            emptied = set.is_empty();
        }
        None => {
            if has_work {
                root.entry(route).or_default().insert((used, outer));
            }
        }
    }
    if emptied {
        root.remove(&route);
    }
}
