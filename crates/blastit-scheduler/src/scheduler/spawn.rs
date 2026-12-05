//! Growing a route's pool: `SPAWN` requests, spawn failures, and the room a
//! new view process needs.

use super::*;

impl Scheduler {
    /// Forks one more worker for `route` until it has `wanted` processes (§4.3).
    ///
    /// Callers: a queued request's route ([`Scheduler::dispatch_queued`],
    /// `wanted = needed_processes`), or [`Scheduler::start`] for a
    /// preforked/eager route (`wanted = 1`). One call sends at most one `SPAWN`,
    /// and every bound below is independent of `slots`: the budget bounds
    /// requests in flight, and a worker with nothing to do is what `wanted`
    /// prevents.
    ///
    /// * one `SPAWN` in flight per route, because init forks sequentially and
    ///   buys nothing from a queue of them;
    /// * until the first real memory measurement, growth waits for
    ///   `pending_ready == 0`, so the derived cap is re-derived between two
    ///   forks instead of being priced from the estimate it is known to
    ///   understate (unless the operator pinned the cap);
    /// * never more than the requests need, nor more than the route may own,
    ///   nor more than the backoff, the starving neighbour, the eviction rule
    ///   and the live-process cap allow.
    pub(super) fn grow(&mut self, route: usize, wanted: u32) -> Result<(), SchedulerError> {
        if self.draining || !self.spawnable(route) {
            // A route the responder answers on its own never gets a view
            // (design §4.6): asking init for one would fork a process no
            // request could ever be dispatched to.
            return Ok(());
        }
        let pool = self.pools.get(&route);
        if pool.is_some_and(|pool| pool.spawning.is_some()) {
            return Ok(());
        }
        if self.measured_view_mem.is_none()
            && self.cfg.max_view_processes.is_none()
            && pool.is_some_and(|pool| pool.pending_ready > 0)
        {
            // Wait for the sample. With `BLASTIT_MAX_VIEW_PROCESSES` set there
            // is nothing to measure, so the gate would only serialize forks
            // for ever.
            return Ok(());
        }
        let owned = pool.map_or(0, ViewSet::len);
        if owned >= wanted {
            return Ok(());
        }
        if owned >= self.process_limit(route) {
            return Ok(());
        }
        if let Some(until) = self.backoff.get(&route).copied()
            && Instant::now() < until
        {
            // R9: a failed fork cools this route's *growth*, never its siblings.
            return Ok(());
        }
        if self.other_route_starved(route) {
            return Ok(());
        }
        if !self.make_room(route)? {
            return Ok(());
        }
        // `make_room` retires at most one process, and the cap it retired for
        // may still be exceeded — a measured cap can land below the number of
        // processes that are already live. Then the spawn waits for the next
        // round of shedding rather than adding to the overshoot.
        if let Some(cap) = self.view_cap()
            && self.live_processes() >= cap
        {
            return Ok(());
        }
        let epoch = self.reload_epoch;
        let route_id = u32::try_from(route).unwrap_or(u32::MAX);
        // The slot is the deadline `expire_spawns` bounds: a `SPAWN` init never
        // answers must not hold the route's growth for ever.
        self.pools.entry(route).or_default().spawning =
            Some((epoch, Instant::now() + self.cfg.request_timeout));
        if let Err(error) = self.ctl_push(Ctl::Spawn { route: route_id }) {
            if let Some(pool) = self.pools.get_mut(&route) {
                pool.spawning = None;
            }
            return Err(error);
        }
        Ok(())
    }

    /// A `SPAWN` that will not be answered: free the slot, cool the route's
    /// growth, leave every sibling and every queued request alone (§4.7).
    ///
    /// Reached from `EXITED { pid: 0 }` (init could not fork) and from
    /// [`Scheduler::expire_spawns`] (no answer at all). A message for a route
    /// with nothing outstanding is stale and does nothing.
    pub(super) fn spawn_failed(&mut self, route: usize) {
        let Some(pool) = self.pools.get_mut(&route) else {
            return;
        };
        if pool.spawning.take().is_none() {
            return;
        }
        self.backoff
            .insert(route, Instant::now() + self.cfg.spawn_backoff);
        // One `manifest.warning`, naming the route and nothing from any request.
        self.emit_warning(format!(
            "route {route}: the view process could not be started"
        ));
        self.forget_if_idle(route);
    }

    /// Frees every spawn slot whose `SPAWN` was never answered (§4.7).
    ///
    /// The slot is booked with `request_timeout` when the `SPAWN` is sent, so a
    /// message that never comes costs the route one backoff instead of holding
    /// its growth until the process exits.
    pub(super) fn expire_spawns(&mut self) {
        let now = Instant::now();
        let expired: Vec<usize> = self
            .pools
            .iter()
            .filter(|(_, pool)| pool.spawning.is_some_and(|(_, deadline)| now >= deadline))
            .map(|(route, _)| *route)
            .collect();
        for route in expired {
            self.spawn_failed(route);
        }
    }

    /// Makes room for a new view process for `route`, or says the spawn has to
    /// wait (§2.4, §8 Sizing).
    ///
    /// A full cap and a reading above `BLASTIT_MEM_HIGH_WATERMARK` both mean a
    /// process has to go first, and both use the same victim: the
    /// least-recently-used view that has nothing in flight and owes nothing to
    /// its own route's queue. Retiring one for memory pressure while the cap
    /// has room is deliberate — §8 Sizing would rather give a process back than
    /// add one to a machine that is already over the watermark.
    ///
    /// Returns `false` when the spawn must not happen: the caller leaves the
    /// request queued.
    pub(super) fn make_room(&mut self, route: usize) -> Result<bool, SchedulerError> {
        let cap_full = self
            .view_cap()
            .is_some_and(|cap| self.live_processes() >= cap);
        let over_watermark = self.above_watermark();
        if !cap_full && !over_watermark {
            return Ok(true);
        }
        let Some(victim) = self.evictable_view(route) else {
            return Ok(false);
        };
        let reason = if cap_full {
            RetireReason::LruCap
        } else {
            RetireReason::MemoryPressure
        };
        self.retire(victim, reason)?;
        Ok(true)
    }

    /// The view that may be retired to make room for `route`.
    ///
    /// It must be live, `READY`, have nothing in flight, and have no request
    /// waiting in the admission queue for its own route. A process that has not
    /// finished the request it was forked for — or one that is still waiting
    /// for its first `READY` — is never the victim: choosing one would kill the
    /// answer to a request that is about to be dispatched, and doing that once
    /// per pump is exactly the livelock this predicate exists to stop. The
    /// least recently used of the candidates wins, across every route but the
    /// asking one: a burst's coldest process goes before a route's only worker
    /// is ever considered.
    pub(super) fn evictable_view(&self, route: usize) -> Option<ViewKey> {
        self.pools
            .values()
            .flat_map(|pool| pool.views.values())
            .filter(|view| {
                view.key.route != route
                    && view.ready
                    && view.inflight == 0
                    // A worker on its way out frees itself; killing it would
                    // only report an eviction for a process that had already
                    // answered its last request.
                    && view.leaving_at().is_none()
                    && !self.route_waiting(view.key.route)
            })
            .min_by_key(|view| view.last_used)
            .map(|view| view.key)
    }

    /// Whether any request still in the admission queue is routed to `route`.
    pub(super) fn route_waiting(&self, route: usize) -> bool {
        if let Some(queue) = self.queue.fair() {
            // A queued websocket message is keyed apart from its route's requests,
            // and it holds the view just as a request does (ADR-0018 point 8).
            let route_key = u32::try_from(route).unwrap_or(u32::MAX);
            return queue.waiting_for_route(route_key)
                || queue.waiting_for_route(super::websocket::ws_route_key(route));
        }
        self.queue.ids().into_iter().any(|stream_id| {
            self.requests
                .get(&stream_id)
                .and_then(|request| request.route)
                == Some(route)
        })
    }
}
