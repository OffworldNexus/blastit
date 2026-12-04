//! Route pools: per-process ceilings, the requests each route holds, and starvation.

use super::admission::View;
use super::*;

impl Scheduler {
    /// The per-process request ceiling in force for `route`: boot data, never a
    /// runtime question (§4.1).
    ///
    /// `None` on the route means `BLASTIT_VIEW_MAX_WORKERS`, and the result is
    /// clamped into `1..=that` so no route can be configured to admit nothing
    /// or more than one process may run.
    pub(super) fn per_process_cap(&self, route: usize) -> u32 {
        let ceiling = self.cfg.view_worker_cap().max(1);
        self.routes
            .get(route)
            .and_then(|info| info.per_process_cap)
            .map_or(ceiling, |cap| cap.clamp(1, ceiling))
    }

    /// Whether `route` may own more than one process: boot data (`ADR-0015`
    /// decision 1).
    pub(super) fn process_pool(&self, route: usize) -> bool {
        self.routes.get(route).is_some_and(|info| info.process_pool)
    }

    /// How many processes `route` may own.
    ///
    /// A pooled (request-per-process) route may own as many as the budget, which
    /// is what the accepted DX promises a route; a threaded route owns exactly
    /// one, because a second copy of the preloaded heap would buy no concurrency
    /// its threads do not already give. Never inferred from a value: with
    /// `BLASTIT_VIEW_MAX_WORKERS=1` a threaded route still owns one process.
    pub(super) fn process_limit(&self, route: usize) -> u32 {
        if self.process_pool(route) {
            self.cfg.max_workers.max(1)
        } else {
            1
        }
    }

    /// The processes `route`'s requests need at its per-process ceiling (§4.3).
    pub(super) fn needed_processes(&self, route: usize) -> u32 {
        self.route_requests(route)
            .div_ceil(self.per_process_cap(route))
    }

    /// Requests `route` has now: in flight plus waiting in the admission queue.
    pub(super) fn route_requests(&self, route: usize) -> u32 {
        let inflight = self.pools.get(&route).map_or(0u32, |pool| {
            pool.views
                .values()
                .map(|view| view.inflight)
                .fold(0u32, u32::saturating_add)
        });
        inflight.saturating_add(u32::try_from(self.queued_for(route)).unwrap_or(u32::MAX))
    }

    /// How many requests are waiting in the admission queue for `route`.
    pub(super) fn queued_for(&self, route: usize) -> usize {
        self.queued_for_streams(route).count()
    }

    /// The admission-queue stream ids routed to `route`.
    ///
    /// [`Admission::routes`] is empty for the FIFO queue, so this reads the
    /// routes off the requests — the same walk [`Scheduler::route_waiting`]
    /// uses, which is why it works for both queue modes.
    pub(super) fn queued_for_streams(&self, route: usize) -> impl Iterator<Item = u32> + '_ {
        self.queue.ids().into_iter().filter(move |stream_id| {
            self.requests
                .get(stream_id)
                .and_then(|request| request.route)
                == Some(route)
        })
    }

    /// Every route with at least one request in the admission queue, in index
    /// order and without repeats.
    pub(super) fn queued_routes(&self) -> Vec<usize> {
        let mut routes: Vec<usize> = self
            .queue
            .ids()
            .into_iter()
            .filter_map(|stream_id| {
                self.requests
                    .get(&stream_id)
                    .and_then(|request| request.route)
            })
            .collect();
        routes.sort_unstable();
        routes.dedup();
        routes
    }

    /// Whether some other route has requests and no process at all (§4.4).
    ///
    /// Deliberately narrow: a route that already owns a worker — busy or not —
    /// can serve from it, so it never holds up another route's growth, or two
    /// busy routes would freeze each other. A route already being forked or one
    /// in backoff is excluded too: nothing this route refuses to do would help
    /// it. `other < route` is the tie-break that keeps two cold routes from
    /// deferring to each other for ever: within one pump the lowest-indexed cold
    /// route forks first, which ends every other route's deferral next time.
    pub(super) fn other_route_starved(&self, route: usize) -> bool {
        self.queued_routes().into_iter().any(|other| {
            other < route
                && self.pools.get(&other).is_none_or(ViewSet::is_empty)
                && !self.backoff.contains_key(&other)
        })
    }

    /// The live view processes: every worker init reported, plus the fork each
    /// route has already been promised (§4.4).
    ///
    /// The derived cap counts **processes**, not routes: the number exists to
    /// bound heap copies, and a copy is per process.
    pub(super) fn live_processes(&self) -> u32 {
        self.pools
            .values()
            .map(ViewSet::len)
            .fold(0u32, u32::saturating_add)
    }

    /// The live worker named by `key`, if the pool still holds it.
    pub(super) fn view_mut(&mut self, key: ViewKey) -> Option<&mut View> {
        self.pools
            .get_mut(&key.route)?
            .views
            .get_mut(&key.pid)
            .filter(|view| view.key == key)
    }

    /// Drops a route's pool once it holds neither a worker nor a promise.
    ///
    /// That is the invariant [`ViewSet`] states, and the reason a route that
    /// served nothing keeps no state.
    pub(super) fn forget_if_idle(&mut self, route: usize) {
        if self.pools.get(&route).is_some_and(ViewSet::is_empty) {
            self.pools.remove(&route);
        }
    }

    /// Emits one `manifest.warning` for the scheduler's own bookkeeping.
    ///
    /// The sentence names a route index or a fixed reason and never a request,
    /// a header or a body value.
    pub(super) fn emit_warning(&mut self, message: String) {
        (self.emit)(Event::now(
            Component::Scheduler,
            EventKind::ManifestWarning(ManifestWarning::new(message)),
        ));
    }
}
