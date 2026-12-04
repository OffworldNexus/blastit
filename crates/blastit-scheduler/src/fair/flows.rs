//! The two levels of the fair queue: one flow, and the turn order of flows.
//!
//! A flow is ordered by the moment it became backlogged, not by a clock. Its
//! `seq` is taken from a counter when its queue goes from empty to non-empty,
//! so a round — one pass over the backlogged flows in `seq` order — is a plain
//! cursor walk: the next turn belongs to the first backlogged flow with a larger
//! `seq` than the cursor, and when there is none the round starts again from
//! the smallest `seq`. Flows that cannot serve a route which is ready are not
//! candidates, so they take no turn.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::ops::Bound;
use std::time::{Duration, Instant};

/// A request waiting in a flow's queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Waiting {
    pub(super) stream_id: u32,
    pub(super) route: u32,
}

/// One client fingerprint inside one outer flow.
pub(super) struct InnerFlow {
    /// Signed surplus in CPU nanoseconds: a turn adds a quantum, a charge takes
    /// the request's cost.
    pub(super) surplus: i64,
    /// Requests of this flow that are being served right now.
    pub(super) in_flight: u32,
    /// Requests waiting for a worker, oldest first.
    pub(super) queue: VecDeque<Waiting>,
    /// The order this flow became backlogged in, among its outer flow's inners.
    pub(super) seq: u64,
    /// When this flow last had a request admitted or charged.
    pub(super) last_active: Instant,
}

impl InnerFlow {
    /// A flow that has nothing queued, owes nothing and is owed nothing.
    pub(super) fn new(now: Instant) -> Self {
        Self {
            surplus: 0,
            in_flight: 0,
            queue: VecDeque::new(),
            seq: 0,
            last_active: now,
        }
    }

    /// Whether one of this flow's waiting requests can be served now.
    pub(super) fn serviceable(&self, ready: &BTreeSet<u32>) -> bool {
        self.queue
            .iter()
            .any(|waiting| ready.contains(&waiting.route))
    }

    /// Takes the oldest waiting request whose route can be served now.
    pub(super) fn take_ready(&mut self, ready: &BTreeSet<u32>) -> Option<Waiting> {
        let index = self
            .queue
            .iter()
            .position(|waiting| ready.contains(&waiting.route))?;
        self.queue.remove(index)
    }

    /// Whether this flow may leave the tables now (see [`forgiven`]).
    pub(super) fn collectable(&self, now: Instant, ttl: Duration) -> bool {
        self.queue.is_empty()
            && self.in_flight == 0
            && forgiven(self.surplus, self.last_active, now, ttl)
    }
}

/// One IP prefix.
pub(super) struct OuterFlow {
    /// Signed surplus in CPU nanoseconds, at the outer level.
    pub(super) surplus: i64,
    /// Requests of this flow that are being served right now.
    pub(super) in_flight: u32,
    /// The inner flows that exist, bounded by the configuration.
    pub(super) inners: HashMap<u64, InnerFlow>,
    /// The backlogged inner flows, by `seq`: the order they became backlogged.
    pub(super) backlog: BTreeMap<u64, u64>,
    /// The `seq` of the inner flow whose turn was last taken in this flow's
    /// current inner round.
    pub(super) cursor: u64,
    /// The order this flow became backlogged in, among the outer flows.
    pub(super) seq: u64,
    /// When this flow last had a request admitted or charged.
    pub(super) last_active: Instant,
}

impl OuterFlow {
    /// A flow that has nothing queued, owes nothing and is owed nothing.
    pub(super) fn new(now: Instant) -> Self {
        Self {
            surplus: 0,
            in_flight: 0,
            inners: HashMap::new(),
            backlog: BTreeMap::new(),
            cursor: 0,
            seq: 0,
            last_active: now,
        }
    }

    /// Whether some inner flow of this one can serve a ready route now.
    pub(super) fn serviceable(&self, ready: &BTreeSet<u32>) -> bool {
        self.backlog.values().any(|key| {
            self.inners
                .get(key)
                .is_some_and(|inner| inner.serviceable(ready))
        })
    }

    /// The inner flow that takes this flow's turn, advancing its inner round.
    pub(super) fn next_inner(&mut self, ready: &BTreeSet<u32>) -> Option<u64> {
        let inners = &self.inners;
        let (seq, key) = next_turn(&self.backlog, self.cursor, |key| {
            inners
                .get(&key)
                .is_some_and(|inner| inner.serviceable(ready))
        })?;
        self.cursor = seq;
        Some(key)
    }

    /// Whether this flow may leave the tables now: nothing inside it, nothing
    /// queued, nothing in flight, and not owing (or forgiven, see [`forgiven`]).
    pub(super) fn collectable(&self, now: Instant, ttl: Duration) -> bool {
        self.inners.is_empty()
            && self.backlog.is_empty()
            && self.in_flight == 0
            && forgiven(self.surplus, self.last_active, now, ttl)
    }
}

/// The first backlogged entry after `cursor` whose flow can be served, wrapping
/// to the start of the round when no later entry can.
///
/// The entries after the cursor come first, so the wrap only visits the ones
/// the round has already passed.
pub(super) fn next_turn<K: Copy>(
    backlog: &BTreeMap<u64, K>,
    cursor: u64,
    mut serviceable: impl FnMut(K) -> bool,
) -> Option<(u64, K)> {
    backlog
        .range((Bound::Excluded(cursor), Bound::Unbounded))
        .chain(backlog.range(..=cursor))
        .find(|(_, key)| serviceable(**key))
        .map(|(seq, key)| (*seq, *key))
}

/// Whether a flow with nothing queued and nothing in flight may be collected.
///
/// A flow that owes nothing goes at once. One in debt stays, so its debt keeps
/// it behind the others, until it has been idle for `ttl`: only then is the
/// debt forgiven.
fn forgiven(surplus: i64, last_active: Instant, now: Instant, ttl: Duration) -> bool {
    surplus >= 0 || now.saturating_duration_since(last_active) > ttl
}
