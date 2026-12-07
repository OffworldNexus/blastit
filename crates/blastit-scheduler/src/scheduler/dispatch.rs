//! Dispatch: handing queued requests to a worker, and the fair walk (§2.4, D5).

use std::collections::BTreeSet;

use super::*;

impl Scheduler {
    // -------------------------------------------------------------- dispatch

    /// Whether a route can take a request right now.
    pub(super) fn can_dispatch(&self, route: usize) -> bool {
        self.slots < self.cfg.max_workers && self.has_dispatchable(route)
    }

    /// Whether some worker of `route` admits a request now (§4.2).
    pub(super) fn has_dispatchable(&self, route: usize) -> bool {
        let cap = self.per_process_cap(route);
        self.pools
            .get(&route)
            .is_some_and(|pool| pool.views.values().any(|view| view.admits(cap)))
    }

    /// Dispatches every queued request it can, spawning views as needed.
    ///
    /// With fair queuing off (the default) this is §2.4's FIFO walk: the
    /// requests are considered in arrival order, and one that cannot be served
    /// — its route's view is not ready — is skipped rather than allowed to hold
    /// up the ones behind it.
    ///
    /// A queued request a mount matched is taken through
    /// [`Scheduler::dispatch_static`] once a slot is free, never through the
    /// view walk: that is what makes "more than `max_workers` static streams
    /// complete in waves" true (§9.2).
    pub(super) fn dispatch_queued(&mut self) -> Result<(), SchedulerError> {
        if self.queue.is_fair() {
            return self.dispatch_queued_fair();
        }
        let queued: Vec<u32> = self.queue.ids();
        for stream_id in queued {
            if !self.queue.contains(stream_id) {
                continue;
            }
            // An accepted websocket's message needs no worker slot, so it is
            // admitted before the budget is looked at.
            if self.ws_accepted(stream_id) {
                self.ws_admit(stream_id)?;
                continue;
            }
            if self.slots >= self.cfg.max_workers {
                return Ok(());
            }
            if self.static_pending(stream_id) {
                if !self.can_dispatch_static() {
                    continue;
                }
                self.dispatch_static(stream_id)?;
                // A miss that a view will answer hands the slot back and puts
                // the request in the queue again as an ordinary one: it leaves
                // for its view in this same walk, or nothing would fork one for
                // it.
                if !self.queue.contains(stream_id) {
                    continue;
                }
            }
            let Some(route) = self
                .requests
                .get(&stream_id)
                .and_then(|request| request.route)
            else {
                continue;
            };
            if self.can_dispatch(route) {
                self.dispatch(stream_id)?;
                continue;
            }
            if !self.has_dispatchable(route) && !self.draining {
                // The route has requests no worker of it can take: grow it by
                // what they need (§4.3). A route that is merely busy keeps its
                // workers and this does nothing.
                self.grow(route, self.needed_processes(route))?;
            }
        }
        Ok(())
    }

    /// The fair walk (D5): dispatch the next request of the surplus round-robin
    /// order, among the routes that can take one right now.
    ///
    /// A route whose view is not ready — or not spawned yet — never holds up
    /// another route: the choice is made among the routes that *can* dispatch,
    /// and a route whose spawn is in flight is simply not one of them yet.
    ///
    /// A flow belongs to the *queue*, not to a route: one client's surplus is
    /// one number however many routes it has work for, so the round is the same
    /// across routes, and a flow whose requests all wait for routes that cannot
    /// take them takes no turn (see [`crate::fair`]).
    pub(super) fn dispatch_queued_fair(&mut self) -> Result<(), SchedulerError> {
        loop {
            // With the budget spent, only websocket messages may go: they need a
            // view, not a slot, so nothing else is considered.
            let slots_free = self.slots < self.cfg.max_workers;
            // A static request never competes for a view's budget, which is the
            // only thing the fair order decides: its eligibility is the slot
            // (`can_dispatch_static`), so it is admitted here and only the view
            // path below is ordered (design §4.6). A `Forward` clears its
            // `static_pending` first, so a handback is ordered like any other
            // request for that route.
            if slots_free && let Some(stream_id) = self.first_static_queued() {
                self.queue.remove(stream_id);
                self.dispatch_static(stream_id)?;
                continue;
            }
            // The routes that can take a request now are the only ones the
            // round may pick from; a route that cannot is grown if nothing of
            // it has a worker, and does not hold up the others.
            let mut ready: BTreeSet<u32> = BTreeSet::new();
            for route in self.queue.routes() {
                if route & WS_KEY != 0 {
                    // A websocket item needs only a view of its route, never a
                    // worker slot: the stream gave its slot back at accept.
                    if self.ws_key_ready(route) {
                        ready.insert(route);
                    }
                } else if slots_free && self.can_dispatch(route as usize) {
                    ready.insert(route);
                } else if slots_free && !self.has_dispatchable(route as usize) && !self.draining {
                    self.grow(route as usize, self.needed_processes(route as usize))?;
                }
            }
            // Taking the request out of the order is the turn it spends: its
            // flow's surplus was already moved by the round that chose it.
            let Some(stream_id) = self.queue.next(&ready) else {
                return Ok(());
            };
            if self.ws_accepted(stream_id) {
                self.ws_admit(stream_id)?;
                continue;
            }
            let slots = self.slots;
            self.dispatch(stream_id)?;
            if self.slots == slots {
                // Its view could not take it after all, which the walk above
                // just said it could: put the request back rather than lose it,
                // and stop, because nothing about the order has changed.
                self.requeue(stream_id);
                return Ok(());
            }
        }
    }

    /// Puts a request that was taken out of the queue but not dispatched back.
    ///
    /// Its `queued_since` is untouched, so a request that this happens to still
    /// has the queue timeout it always had. It goes back to the front of its
    /// own flow's queue; if that flow had drained, it joins the end of the
    /// current pass, as any newly backlogged flow does.
    pub(super) fn requeue(&mut self, stream_id: u32) {
        let now = Instant::now();
        let route = self
            .requests
            .get(&stream_id)
            .and_then(|request| request.route)
            .and_then(|route| u32::try_from(route).ok())
            .unwrap_or(u32::MAX);
        let flow = self
            .requests
            .get(&stream_id)
            .and_then(|request| request.flow);
        self.queue.restore(stream_id, route, flow, now);
    }

    /// Hands one request to its view, rewriting its id (§3.1).
    pub(super) fn dispatch(&mut self, stream_id: u32) -> Result<(), SchedulerError> {
        // An accepted websocket has no `REQ_HEAD` to send: its messages are
        // admitted by `ws_admit`, and nothing else may dispatch it.
        if self.ws_accepted(stream_id) {
            return Ok(());
        }
        let Some((key, id, _out)) = self.reserve(stream_id) else {
            return Ok(());
        };
        let now = Instant::now();
        let (raw, body, end, extra_credit) = {
            let Some(request) = self.requests.get_mut(&stream_id) else {
                return Ok(());
            };
            request.queued_since = None;
            request.dispatched_at = Some(now);
            request.deadline = Some(
                now + self
                    .cfg
                    .dispatch_timeout
                    .unwrap_or(self.cfg.request_timeout),
            );
            request.view = Some((key, id));
            request.slots = true;
            (
                request.raw.take(),
                std::mem::take(&mut request.body),
                request.end_seen,
                // A view starts with `INITIAL_WINDOW` of response credit, so
                // anything http granted on top of that has to be handed over.
                request.download_credit.saturating_sub(INITIAL_WINDOW),
            )
        };
        self.queue.remove(stream_id);
        self.dispatch.insert((key, id), stream_id);
        self.slots += 1;

        // A routed request always carries its raw head until here, so this is
        // the whole frame the view gets, id rewritten and payload untouched.
        debug_assert!(raw.is_some(), "a dispatched request carries its raw head");
        if let Some(mut raw) = raw {
            raw.set_id(id);
            self.view_push_raw(key, raw)?;
        }
        if extra_credit > 0 {
            self.view_push(
                key,
                id,
                Frame::Window {
                    bytes: extra_credit,
                },
            )?;
        }
        for chunk in body {
            self.view_push(key, id, Frame::ReqBody(chunk))?;
        }
        if end {
            self.view_push(key, id, Frame::ReqEnd)?;
        }
        Ok(())
    }

    /// Takes a worker slot and a request id for `stream_id`, from the LRU worker
    /// of its route that admits one (§4.2).
    ///
    /// The least-recently-used admitting worker wins, ties by ascending pid: a
    /// request never queues behind a busy sibling while an idle one exists, and
    /// `last_used` stays the scheduler's one notion of recency, shared with
    /// eviction.
    pub(super) fn reserve(&mut self, stream_id: u32) -> Option<(ViewKey, u32, Outbound)> {
        let route = self.requests.get(&stream_id)?.route?;
        let cap = self.per_process_cap(route);
        let last_used = self.lru;
        let pool = self.pools.get_mut(&route)?;
        let pid = pool
            .views
            .values()
            .filter(|view| view.admits(cap))
            .min_by_key(|view| (view.last_used, view.key.pid))
            .map(|view| view.key.pid)?;
        let view = pool.views.get_mut(&pid)?;
        let out = view.out.clone()?;
        let id = view.allocate_request_id();
        view.inflight += 1;
        view.sent += 1;
        view.idle_since = None;
        view.last_used = last_used;
        if self.cfg.max_requests > 0 && view.sent >= self.cfg.max_requests {
            view.stopping = true;
        }
        self.lru = last_used.wrapping_add(1);
        Some((view.key, id, out))
    }

    /// The queue towards one worker, if that worker is still the live one of its
    /// route.
    ///
    /// The `key` filter is what keeps a frame from reaching whichever sibling
    /// shares the route: `(route, pid)` is the only identity a `view.chan` frame
    /// has.
    pub(super) fn view_out(&self, key: ViewKey) -> Option<Outbound> {
        self.pools
            .get(&key.route)
            .and_then(|pool| pool.views.get(&key.pid))
            .filter(|view| view.key == key)
            .and_then(|view| view.out.clone())
    }
}
