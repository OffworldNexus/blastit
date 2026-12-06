//! HTTP flows at their debt floor under contention (ADR-0018 point 7(3)).
//!
//! A flow whose surplus sits at `-BLASTIT_FQ_MAX_DEBT` has spent its whole debt
//! cap. While a request of another flow waits, its HTTP requests are cut: its
//! view stops being fed, and the waiting flow is admitted. Websockets have the
//! same rule in `websocket::expire`.

use super::*;

/// One request in the admission queue, as the contention check reads it.
struct Waiter {
    stream_id: u32,
    flow: Option<FlowRef>,
    route: Option<usize>,
    /// Whether this request's route can take a request once a worker slot frees:
    /// a view of it admits one now, or its pool may still grow.
    can_take_a_slot: bool,
}

impl Scheduler {
    /// Cuts every HTTP request whose flow sits at the debt floor while another
    /// flow's request waits and cutting it would help that request.
    ///
    /// * A **candidate** is a plain HTTP request (a websocket is `expire_ws`'s),
    ///   not yet answered, whose flow is at `-BLASTIT_FQ_MAX_DEBT`
    ///   ([`FairQueue::at_debt_floor`]). It is dispatched to a view, or waiting
    ///   in the queue for its first dispatch.
    /// * **Contention** is a queued request of a *different* flow. A flow's own
    ///   queued requests do not count: they wait behind its own debt, and they
    ///   hold no other client up.
    /// * **Help.** A pending head holds a place in the queue, and the ADR refuses
    ///   it under contention, so any other flow's waiter counts. A dispatched
    ///   stream holds a worker slot and its route's view capacity. Cutting it
    ///   helps a waiter on the same route, or, when every worker slot is in use,
    ///   a waiter whose route can take a slot. A waiter on another route whose
    ///   own per-route limit is what holds it back is not helped, so it does not
    ///   count.
    /// * The waiters are read once per pass, and every candidate is judged
    ///   against that snapshot. Two flows at the floor that both wait therefore
    ///   both count for each other, and both are cut in the same pass.
    ///
    /// Without fair queuing no flow exists to sit at a floor, so this does nothing.
    pub(super) fn expire_http_debt(&mut self) -> Result<(), SchedulerError> {
        let Some(fair) = self.queue.fair() else {
            return Ok(());
        };
        if self.queue.is_empty() {
            return Ok(());
        }
        let waiters: Vec<Waiter> = self
            .queue
            .ids()
            .into_iter()
            .filter_map(|stream_id| {
                let request = self.requests.get(&stream_id)?;
                Some(Waiter {
                    stream_id,
                    flow: request.flow,
                    route: request.route,
                    can_take_a_slot: request
                        .route
                        .is_some_and(|route| self.route_can_take_a_slot(route)),
                })
            })
            .collect();
        let candidates: Vec<u32> = self
            .requests
            .values()
            .filter(|request| {
                request.ws.is_none()
                    && !request.complete
                    && (request.view.is_some() || self.queue.contains(request.stream_id))
                    && request.flow.is_some_and(|flow| fair.at_debt_floor(&flow))
            })
            .map(|request| request.stream_id)
            .collect();
        for stream_id in candidates {
            if self.contended(stream_id, &waiters) {
                self.cut_at_floor(stream_id)?;
            }
        }
        Ok(())
    }

    /// Whether a waiter of another flow, which the cut of `stream_id` would help,
    /// is in `waiters`.
    fn contended(&self, stream_id: u32, waiters: &[Waiter]) -> bool {
        let Some(request) = self.requests.get(&stream_id) else {
            return false;
        };
        let Some(flow) = request.flow else {
            return false;
        };
        let dispatched = request.view.is_some();
        let slots_full = self.slots >= self.cfg.max_workers;
        waiters.iter().any(|waiter| {
            if waiter.stream_id == stream_id || waiter.flow == Some(flow) {
                return false;
            }
            if !dispatched {
                return true;
            }
            (waiter.route.is_some() && waiter.route == request.route)
                || (slots_full && waiter.can_take_a_slot)
        })
    }

    /// Whether `route` can take a request once a worker slot frees: one of its
    /// views admits a request now, or its pool may still grow. A route that has
    /// its views all busy at their per-process cap, and may not grow, cannot.
    fn route_can_take_a_slot(&self, route: usize) -> bool {
        if self.has_dispatchable(route) {
            return true;
        }
        let owned = self.pools.get(&route).map_or(0, ViewSet::len);
        owned < self.process_limit(route)
    }

    /// Ends one request at its floor. A dispatched request is answered
    /// (`RESP_ABORT`, or `503` with `Retry-After: 1` before its head) and its view
    /// is told to stop. A queued one is refused at once and never reaches a view.
    fn cut_at_floor(&mut self, stream_id: u32) -> Result<(), SchedulerError> {
        let view = self
            .requests
            .get(&stream_id)
            .and_then(|request| request.view);
        let Some((key, id)) = view else {
            return self.reject(
                stream_id,
                503,
                "Service Unavailable",
                "unavailable\n",
                Outcome::DebtCap,
                Some(1),
            );
        };
        self.fail_request_retry(stream_id, Outcome::DebtCap, 503, Some(1))?;
        self.view_push(key, id, Frame::Cancel)
    }
}
