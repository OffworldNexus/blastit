//! Fair queuing between clients (ARCHITECTURE.md §2.4, D5).
//!
//! The problem is the one §2.4's plain `BLASTIT_QUEUE_SIZE` FIFO has: with one
//! queue, requests are served in arrival order, so one client that sends a burst
//! — or one client whose requests are expensive — fills the worker budget and
//! everyone else waits behind it. With fair queuing on, the waiting requests are
//! ordered by **surplus round-robin (SRR)** instead.
//!
//! # Two levels
//!
//! Every waiting request belongs to a **flow**:
//!
//! * an **outer** flow, keyed by the client's IP prefix
//!   (`BLASTIT_FQ_OUTER_PREFIX_V4`, `BLASTIT_FQ_OUTER_PREFIX_V6`): one abusive
//!   network cannot starve another;
//! * an **inner** flow, keyed by a hash of the client address and of the
//!   headers and cookies the operator listed (`BLASTIT_FQ_INNER_HEADERS`,
//!   `BLASTIT_FQ_INNER_COOKIES`, `BLASTIT_FQ_INNER_INCLUDE_IP`): one browser
//!   behind a NAT cannot starve its neighbours.
//!
//! An outer flow spends its turn on one turn of its own inner round.
//!
//! # Surplus, quantum and turns
//!
//! Every flow, at both levels, keeps a signed **surplus** in CPU nanoseconds,
//! starting at `0`. At its turn a backlogged flow gains one **quantum**,
//! `BLASTIT_FQ_QUANTUM` (default `20ms`, read as `1ms` when it is shorter). A
//! flow whose surplus is then positive dispatches **one** waiting request — the
//! oldest one whose route can take it now — and passes its turn. A flow whose
//! surplus is zero or less passes its turn and keeps the quantum it gained. A
//! flow with no request whose route can take one now is not a candidate: it
//! takes no turn and gains nothing, so a route whose view is not ready never
//! holds up another route.
//!
//! An outer flow that spends its turn on an inner pass which dispatches nothing
//! gives its quantum back: waiting on a debtor's repayment earns the network no
//! credit, so the network's debt is not forgiven by its own idle turns.
//!
//! A **round** is one pass over the backlogged flows in the order each one
//! became backlogged. A flow that becomes backlogged joins the end of the
//! current pass, and a new round starts when every backlogged flow has had its
//! turn. No timer defines a round: when no candidate is positive, rounds repeat
//! at once, each adding a quantum, until one is. The queue never idles while a
//! request waits for a route that can take it.
//!
//! # Charging during and after the send
//!
//! A request's CPU is known only once the view has spent it, so it is charged
//! after the send ([`FairQueue::debit`]). A view streams the CPU of each send as a
//! `COST` frame before that send (ADR-0018), and the scheduler subtracts it from
//! the surplus of the request's inner and outer flow at that moment; the close of
//! the request subtracts the rest. Only CPU is ever subtracted, never wall time,
//! so a request that waits on I/O costs its flow nothing. Each charge is the
//! view's CPU, capped by the wall time the scheduler observed for that stream. A
//! surplus can therefore go negative, and that is the point. It is
//! floored at `-BLASTIT_FQ_MAX_DEBT` (default `5s`): a charge that would go lower
//! clamps the surplus to the floor, and the part below it is not kept. The
//! `request` event's `cost_ns` still carries the full charge.
//!
//! # Debt, idleness and collection
//!
//! A negative surplus is debt. Its flow waits, gaining one quantum per round,
//! until the debt is repaid, which takes about `debt / quantum` rounds; under
//! contention that is behind every flow that has not overspent. A positive
//! surplus resets to `0` when the flow's backlog empties, so being idle never
//! banks credit. Debt stays until it is repaid or forgiven: a flow with nothing
//! queued and nothing in flight is collected at once when it owes nothing, and
//! otherwise after `BLASTIT_FQ_DEBT_TTL` (default `30s`, read as `1s` when it is
//! shorter) without a new item. Charges for requests still in flight keep
//! arriving, so going quiet cannot launder debt.
//!
//! `BLASTIT_FQ_BURST` no longer exists. A newly backlogged flow's first quantum
//! is its allowance before it queues behind the others; a second allowance would
//! grant the same thing twice. The virtual clock of the earlier design is gone
//! with it, and nothing else orders the queue.
//!
//! # One clock
//!
//! Every method that needs the time of day takes it as an argument, and the
//! scheduler converts its own clock once per event (`Instant::now()` on tokio's
//! clock, `.into_std()`). Nothing in here reads a clock of its own, so the
//! instant a flow is stamped with and the instant its idleness is measured
//! against are always the same clock.
//!
//! # Bounded tables
//!
//! Both levels are bounded (`BLASTIT_FQ_OUTER_MAX`,
//! `BLASTIT_FQ_INNER_MAX_PER_OUTER`, `BLASTIT_FQ_INNER_MAX`). An outer flow that
//! does not fit shares one **overflow** flow with every other one that does not
//! fit, and so does an inner flow. A request whose client address cannot be read
//! at all (`peer_addr` was not an address) goes to the overflow flow too, because
//! "we cannot tell who this is" is the same statement as "we cannot keep this
//! apart from the others". The tables therefore cannot grow with the number of
//! clients that have ever connected.
//!
//! # Privacy
//!
//! The inner key is a hash of header values and cookies: personal data and
//! secrets, which §8.1 forbids logging. So the hash is never logged either —
//! [`FlowRef`]'s `Debug` prints the IP prefix and hides the key — and the hasher
//! is seeded per process ([`std::collections::hash_map::RandomState`]), so the
//! keys cannot be precomputed from outside.
//!
//! # Deviations from the reference implementation
//!
//! * Its two fixed lanes (events, loop steps) become one lane per **route**.
//!   blastit's admission queue only ever serves the route a queued request
//!   belongs to, and a route whose view is not ready must not hold up the
//!   routes whose views are. Routes compete for one worker budget, so the turn
//!   order is kept across routes.
//! * Its cost is the loop time it measures itself, charged while the request
//!   runs; blastit's is the CPU the view process spent (D5, ADR-0018): streamed
//!   as `COST` frames before each send, and closed by the request's end report,
//!   each capped by the scheduler's wall time, never wall time itself.

use std::collections::hash_map::RandomState;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::Instant;

use crate::config::FairConfig;

mod flows;
mod keys;
mod resolve;

use flows::{InnerFlow, OuterFlow, Waiting, next_turn};
pub(crate) use keys::{Cost, FlowRef};
use keys::{INNER_OVERFLOW, OVERFLOW_OUTER, OuterKey};

/// What one queued request is waiting as.
struct Entry {
    /// The route it must be dispatched to.
    route: u32,
    /// Its flow.
    flow: FlowRef,
}

/// The two-level fair queue (see the module documentation).
///
/// A `FairQueue` only decides *order*: which of the queued requests goes next.
/// Admission itself — the worker budget, the per-view cap, the queue size — is
/// the scheduler's, unchanged.
pub(crate) struct FairQueue {
    /// The outer flows, bounded by `BLASTIT_FQ_OUTER_MAX`.
    outers: HashMap<OuterKey, OuterFlow>,
    /// The outer flows with work, by the order they became backlogged.
    root: BTreeMap<u64, OuterKey>,
    /// The `seq` of the outer flow whose turn was last taken in this round.
    root_cursor: u64,
    /// Every waiting request, and what it is waiting for.
    entries: HashMap<u32, Entry>,
    /// The overflow outer flow, once one has been handed out.
    overflow_outer: Option<OuterKey>,
    /// How many inner flows exist, across every outer flow.
    inner_count: usize,
    /// The last `seq` handed out, at either level.
    seq: u64,
    cfg: FairConfig,
    /// Per-process random: the inner keys cannot be precomputed outside.
    hasher: RandomState,
}

impl FairQueue {
    /// An empty queue with this configuration.
    pub(crate) fn new(cfg: FairConfig) -> Self {
        Self {
            outers: HashMap::new(),
            root: BTreeMap::new(),
            root_cursor: 0,
            entries: HashMap::new(),
            overflow_outer: None,
            inner_count: 0,
            seq: 0,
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

    /// The next request to serve, given the routes that can take one now.
    ///
    /// This is the surplus round-robin walk of the module documentation: the
    /// outer round picks an outer flow, which spends its turn on one turn of its
    /// inner round, and the first inner flow with a positive surplus and a
    /// request a ready route can take dispatches it. Every pass that does not
    /// dispatch adds a quantum to the candidates it visited, so the loop ends.
    pub(crate) fn next(&mut self, ready: &BTreeSet<u32>) -> Option<u32> {
        let quantum = self.cfg.quantum_ns();
        loop {
            let outer_key = self.next_outer(ready)?;
            let outer = self.outers.get_mut(&outer_key)?;
            outer.surplus = outer.surplus.saturating_add(quantum);
            if outer.surplus <= 0 {
                continue;
            }
            let inner_key = outer.next_inner(ready)?;
            let inner = outer.inners.get_mut(&inner_key)?;
            inner.surplus = inner.surplus.saturating_add(quantum);
            if inner.surplus <= 0 {
                // The outer's turn was spent on an inner pass that dispatched
                // nothing: the quantum it gained is given back, so the network
                // earns no credit while one of its flows repays a debt.
                outer.surplus = outer.surplus.saturating_sub(quantum);
                continue;
            }
            let waiting = inner.take_ready(ready)?;
            self.entries.remove(&waiting.stream_id);
            self.settle(outer_key, inner_key);
            return Some(waiting.stream_id);
        }
    }

    /// The outer flow whose turn it is, advancing the outer round.
    fn next_outer(&mut self, ready: &BTreeSet<u32>) -> Option<OuterKey> {
        let outers = &self.outers;
        let (seq, key) = next_turn(&self.root, self.root_cursor, |key| {
            outers
                .get(&key)
                .is_some_and(|outer| outer.serviceable(ready))
        })?;
        self.root_cursor = seq;
        Some(key)
    }

    /// Brings the ordered backlogs up to date after `inner_key` of `outer_key`
    /// gave up a request: an emptied backlog forfeits its unspent surplus.
    fn settle(&mut self, outer_key: OuterKey, inner_key: u64) {
        let Some(outer) = self.outers.get_mut(&outer_key) else {
            return;
        };
        let Some(inner) = outer.inners.get_mut(&inner_key) else {
            return;
        };
        if !inner.queue.is_empty() {
            return;
        }
        inner.surplus = inner.surplus.min(0);
        outer.backlog.remove(&inner.seq);
        if outer.backlog.is_empty() {
            outer.surplus = outer.surplus.min(0);
            self.root.remove(&outer.seq);
        }
    }

    /// Queue `stream_id`, which is waiting for `route` in `flow`, at the back of
    /// its flow.
    ///
    /// `now` is the caller's clock, the same one [`FairQueue::debit`],
    /// [`FairQueue::release`] and [`FairQueue::gc`] are given: what is stamped
    /// here is what those rules compare against.
    pub(crate) fn push(&mut self, stream_id: u32, route: u32, flow: FlowRef, now: Instant) {
        self.enqueue(stream_id, route, flow, now, false);
    }

    /// Put back a request that was taken out of the order but not dispatched.
    ///
    /// It goes to the front of its flow's queue. If that flow had drained, the
    /// flow becomes backlogged again and joins the end of the current pass, as
    /// any newly backlogged flow does.
    pub(crate) fn restore(&mut self, stream_id: u32, route: u32, flow: FlowRef, now: Instant) {
        self.enqueue(stream_id, route, flow, now, true);
    }

    /// Queue or restore one request (see [`FairQueue::push`] and
    /// [`FairQueue::restore`]), creating whatever flow is missing.
    fn enqueue(&mut self, stream_id: u32, route: u32, flow: FlowRef, now: Instant, front: bool) {
        let FlowRef { outer, inner } = flow;
        let inner_seq = self.next_seq();
        let outer_seq = self.next_seq();
        let outer_flow = self
            .outers
            .entry(outer)
            .or_insert_with(|| OuterFlow::new(now));
        outer_flow.last_active = now;
        if !outer_flow.inners.contains_key(&inner) {
            self.inner_count = self.inner_count.saturating_add(1);
        }
        let inner_flow = outer_flow
            .inners
            .entry(inner)
            .or_insert_with(|| InnerFlow::new(now));
        inner_flow.last_active = now;
        if inner_flow.queue.is_empty() {
            // This flow became backlogged: it joins the end of the current pass.
            inner_flow.seq = inner_seq;
            outer_flow.backlog.insert(inner_seq, inner);
            if outer_flow.backlog.len() == 1 {
                outer_flow.seq = outer_seq;
                self.root.insert(outer_seq, outer);
            }
        }
        let waiting = Waiting { stream_id, route };
        if front {
            inner_flow.queue.push_front(waiting);
        } else {
            inner_flow.queue.push_back(waiting);
        }
        self.entries.insert(stream_id, Entry { route, flow });
    }

    /// The next `seq`, which orders flows by the moment they became backlogged.
    fn next_seq(&mut self) -> u64 {
        self.seq = self.seq.saturating_add(1);
        self.seq
    }

    /// Forget a queued request: it timed out, was cancelled, or was dispatched.
    ///
    /// Idempotent, and cheap when the request is not queued at all.
    pub(crate) fn remove(&mut self, stream_id: u32) {
        let Some(entry) = self.entries.remove(&stream_id) else {
            return;
        };
        let FlowRef { outer, inner } = entry.flow;
        let Some(outer_flow) = self.outers.get_mut(&outer) else {
            return;
        };
        let Some(inner_flow) = outer_flow.inners.get_mut(&inner) else {
            return;
        };
        inner_flow
            .queue
            .retain(|waiting| waiting.stream_id != stream_id);
        self.settle(outer, inner);
    }

    /// Whether `flow`'s surplus sits at the `-BLASTIT_FQ_MAX_DEBT` floor: it has
    /// spent its whole debt cap, the most a flow can owe. The scheduler cuts such
    /// a flow's requests under contention (ADR-0018 point 7(3)).
    pub(crate) fn at_debt_floor(&self, flow: &FlowRef) -> bool {
        let floor = -self.cfg.max_debt_ns();
        self.outers
            .get(&flow.outer)
            .and_then(|outer| outer.inners.get(&flow.inner))
            .is_some_and(|inner| inner.surplus <= floor)
    }

    /// Charge a flow for one request (see [`Cost`] and the module documentation).
    ///
    /// Both levels are charged the full cost, and each is floored at
    /// `-BLASTIT_FQ_MAX_DEBT`: a charge that would go lower clamps the surplus to
    /// that floor, and the part below it is not kept.
    pub(crate) fn debit(&mut self, flow: &FlowRef, cost: Cost, now: Instant) {
        let floor = -self.cfg.max_debt_ns();
        let charge = i64::try_from(cost.0).unwrap_or(i64::MAX);
        let Some(outer_flow) = self.outers.get_mut(&flow.outer) else {
            return;
        };
        outer_flow.surplus = outer_flow.surplus.saturating_sub(charge).max(floor);
        outer_flow.last_active = now;
        if let Some(inner_flow) = outer_flow.inners.get_mut(&flow.inner) {
            inner_flow.surplus = inner_flow.surplus.saturating_sub(charge).max(floor);
            inner_flow.last_active = now;
        }
    }

    /// One request of this flow ended: it may leave the tables now.
    pub(crate) fn release(&mut self, flow: FlowRef, now: Instant) {
        if let Some(outer_flow) = self.outers.get_mut(&flow.outer) {
            outer_flow.in_flight = outer_flow.in_flight.saturating_sub(1);
            if let Some(inner_flow) = outer_flow.inners.get_mut(&flow.inner) {
                inner_flow.in_flight = inner_flow.in_flight.saturating_sub(1);
            }
        }
        self.collect(flow.outer, now);
    }

    /// Collect every flow that may be collected now.
    ///
    /// [`FairQueue::release`] does this for the flow of the request that just
    /// ended; this is the sweep for a flow whose last request ended long ago
    /// while the queue stayed busy.
    pub(crate) fn gc(&mut self, now: Instant) {
        let keys: Vec<OuterKey> = self.outers.keys().copied().collect();
        for key in keys {
            self.collect(key, now);
        }
    }

    /// Collects what may be collected in one outer flow: its inner flows first,
    /// then the outer flow itself once it is empty.
    fn collect(&mut self, key: OuterKey, now: Instant) {
        let ttl = self.cfg.debt_ttl;
        let Some(outer_flow) = self.outers.get_mut(&key) else {
            return;
        };
        let dead: Vec<u64> = outer_flow
            .inners
            .iter()
            .filter(|(_, inner)| inner.collectable(now, ttl))
            .map(|(inner_key, _)| *inner_key)
            .collect();
        for inner_key in dead {
            if outer_flow.inners.remove(&inner_key).is_some() {
                self.inner_count = self.inner_count.saturating_sub(1);
            }
        }
        if !outer_flow.collectable(now, ttl) {
            return;
        }
        self.outers.remove(&key);
        if self.overflow_outer == Some(key) {
            self.overflow_outer = None;
        }
    }

    /// The flow every request that cannot be told apart shares (D5).
    ///
    /// It is the key the overflow tables hand out and the key an unreadable
    /// peer gets, so a scheduler with no flow of its own can still queue a
    /// request somewhere it will be served fairly.
    pub(crate) fn overflow_flow() -> FlowRef {
        FlowRef {
            outer: OVERFLOW_OUTER,
            inner: INNER_OVERFLOW,
        }
    }
}
