//! Admitting a request: the worker slot, the queue and the static gate (§2.4, §9.2).

use super::response::retry_after_seconds;
use super::*;

impl Scheduler {
    /// Hands a request whose head/body is ready to the admission machinery.
    ///
    /// A request to a route with `[route.static]` is admitted by the slot alone
    /// (design §4.6): its static branch comes before `can_dispatch`, because no
    /// view exists to be asked.
    pub(super) fn admit_ready(&mut self, stream_id: u32) -> Result<(), SchedulerError> {
        if self.static_pending(stream_id) {
            return self.admit_static(stream_id);
        }
        let Some(route) = self
            .requests
            .get(&stream_id)
            .and_then(|request| request.route)
        else {
            return Ok(());
        };
        // While a save does not load, a request for a view is answered `500` at once: before
        // any slot, queue entry or spawn, so no view is asked for it (`dev_error.rs`, #643).
        if self.dev_error.is_some() {
            return self.answer_dev_error(stream_id);
        }
        let retry_after = retry_after_seconds(self.cfg.queue_timeout);
        // A reload's drain admits nothing it cannot serve, but it queues: the
        // replacement serves what arrives (`reject_unserved`).
        if self.draining && !self.reload_drain {
            self.reject(
                stream_id,
                503,
                "Service Unavailable",
                "draining\n",
                Outcome::QueueFull,
                Some(retry_after),
            )
        } else if self.can_dispatch(route) {
            self.dispatch(stream_id)
        } else if self.queue.len() >= self.cfg.queue_size {
            self.reject(
                stream_id,
                503,
                "Service Unavailable",
                "queue full\n",
                Outcome::QueueFull,
                Some(retry_after),
            )
        } else {
            self.enqueue(stream_id);
            Ok(())
        }
    }

    /// Admits a request a mount may answer itself (§9.2): the same bounded
    /// queue, `queue_timeout` and `503` + `Retry-After` as the view path, with
    /// the slot as the only eligibility.
    pub(super) fn admit_static(&mut self, stream_id: u32) -> Result<(), SchedulerError> {
        let retry_after = retry_after_seconds(self.cfg.queue_timeout);
        // A reload's drain admits nothing it cannot serve, but it queues: the
        // replacement serves what arrives (`reject_unserved`).
        if self.draining && !self.reload_drain {
            self.reject(
                stream_id,
                503,
                "Service Unavailable",
                "draining\n",
                Outcome::QueueFull,
                Some(retry_after),
            )
        } else if self.can_dispatch_static() {
            self.dispatch_static(stream_id)
        } else if self.queue.len() >= self.cfg.queue_size {
            self.reject(
                stream_id,
                503,
                "Service Unavailable",
                "queue full\n",
                Outcome::QueueFull,
                Some(retry_after),
            )
        } else {
            self.enqueue(stream_id);
            Ok(())
        }
    }

    /// Whether a static answer may take a slot: `slots < max_workers`, with no
    /// view involved (design §4.6).
    ///
    /// Because a static response keeps its slot until its last byte — or its
    /// read result — this bound is also the reader and descriptor bound: at most
    /// `max_workers` reads and `max_workers` static descriptors.
    pub(super) fn can_dispatch_static(&self) -> bool {
        self.slots < self.cfg.max_workers
    }

    /// Whether `stream_id` has matched a mount and not resolved yet.
    pub(super) fn static_pending(&self, stream_id: u32) -> bool {
        self.requests
            .get(&stream_id)
            .is_some_and(|request| request.static_pending)
    }

    /// Whether a static read still owns `stream_id`.
    ///
    /// A `pread` cannot be cancelled, so a timed-out or cancelled request keeps
    /// its slot and its descriptor until the read returns: the result releases
    /// both, and never the timeout (design §4.6).
    pub(super) fn static_read_parked(&self, stream_id: u32) -> bool {
        self.requests
            .get(&stream_id)
            .is_some_and(|request| request.pumping)
    }

    /// The first queued request that still has to resolve against a mount's
    /// root.
    ///
    /// Only used by the fair walk, whose ordering is a view-budget decision and
    /// has nothing to say about a request that never touches a view.
    pub(super) fn first_static_queued(&self) -> Option<u32> {
        self.queue.ids().into_iter().find(|stream_id| {
            self.requests
                .get(stream_id)
                .is_some_and(|request| request.static_pending && request.static_parts.is_some())
        })
    }

    /// Answers every request the scheduler can no longer serve (bug #318): with
    /// `503` + `Retry-After`, or, in a reload's drain, by handing it back to http
    /// (`Frame::Retry`, see [`Scheduler::hand_back`]). `force` is the scheduler's
    /// exit: nothing is kept.
    ///
    /// An unserved request holds no slot, no view and no answer. Draining
    /// refuses to fork (`grow`) and admits nothing new, so while draining the
    /// only request worth keeping is a queued one that a worker still up will
    /// take (a graceful SIGTERM drain serves it, as it always has). Every other
    /// request, including one still collecting its body, would wait for a worker
    /// that never comes, and a request that is not queued at all is answered at
    /// once: admission would refuse it the same way when its body completed.
    /// A reload's queue is kept until the exit (or its own queue timeout), so the
    /// replacement can take it.
    pub(super) fn reject_unserved(&mut self, force: bool) -> Result<(), SchedulerError> {
        if !force && !self.draining {
            return Ok(());
        }
        if !force && self.reload_drain {
            return Ok(());
        }
        let unserved: Vec<u32> = self
            .requests
            .values()
            .filter(|request| !request.complete && request.view.is_none() && !request.slots)
            .map(|request| request.stream_id)
            .filter(|stream_id| force || !self.servable_while_draining(*stream_id))
            .collect();
        if unserved.is_empty() {
            return Ok(());
        }
        let retry_after = retry_after_seconds(self.cfg.queue_timeout);
        for stream_id in unserved {
            self.queue.remove(stream_id);
            self.learn_fallback_queue
                .retain(|queued| *queued != stream_id);
            if self.reload_drain && self.can_hand_back(stream_id) {
                self.hand_back(stream_id)?;
                continue;
            }
            self.reject(
                stream_id,
                503,
                "Service Unavailable",
                "draining\n",
                Outcome::QueueFull,
                Some(retry_after),
            )?;
        }
        Ok(())
    }

    /// Whether an unserved request may go back to http: a plain request, not a
    /// websocket upgrade, which the replacement cannot re-send.
    fn can_hand_back(&self, stream_id: u32) -> bool {
        self.requests
            .get(&stream_id)
            .is_some_and(|request| request.ws.is_none())
    }

    /// Hands a request the scheduler never dispatched back to http (`RETRY`), with
    /// the wait its queue limit still leaves it. http re-sends it to the
    /// replacement scheduler on the same connection, or answers `503` itself
    /// (`Frame::Retry`). The request is forgotten here without an event: the
    /// replacement reports it when it answers.
    fn hand_back(&mut self, stream_id: u32) -> Result<(), SchedulerError> {
        // Read before the record goes. A request queued behind a busy route keeps the
        // busy limit it was queued under (`busy_queued`, see `queue_limit`): by this
        // hand-back its view is usually gone, so the route alone would read as idle.
        let limit = self
            .queue_limit(stream_id)
            .unwrap_or(self.cfg.queue_timeout);
        let Some(request) = self.requests.remove(&stream_id) else {
            return Ok(());
        };
        let now = Instant::now();
        let waited = request
            .queued_since
            .map_or(Duration::ZERO, |since| now.duration_since(since));
        let left = limit.saturating_sub(waited);
        let wait_ms = u32::try_from(left.as_millis()).unwrap_or(u32::MAX);
        if let Some(flow) = request.flow {
            self.queue.release_flow(flow, now);
        }
        self.http_push(stream_id, Frame::Retry { wait_ms })
    }

    /// Whether a request that is still queued keeps a worker to be served by
    /// while the drain runs: a static answer (which needs only a slot), or a view
    /// of its route that is up. A request outside both queues is never servable.
    fn servable_while_draining(&self, stream_id: u32) -> bool {
        let Some(request) = self.requests.get(&stream_id) else {
            return false;
        };
        if self.queue.contains(stream_id) {
            return request.static_pending
                || request.route.is_some_and(|route| self.has_live_view(route));
        }
        self.learn_fallback_queue.contains(&stream_id)
            && self
                .learn_route()
                .is_some_and(|route| self.has_live_view(route))
    }

    /// Whether `route` has a view process: forked, ready or not. A pool whose
    /// only fork is still in flight (`spawning`, no pid yet) does not count, and
    /// a drain never waits for one.
    fn has_live_view(&self, route: usize) -> bool {
        self.pools
            .get(&route)
            .is_some_and(|pool| !pool.views.is_empty())
    }

    /// How many requests are still collecting a structured body.
    pub(super) fn buffering_count(&self) -> usize {
        self.requests
            .values()
            .filter(|request| {
                // Only a half-collected structured body holds bytes: an
                // `AllowEmptyOnly` request waiting for its `REQ_END` holds
                // none, so it must not take a buffer slot from a route that
                // does buffer.
                matches!(request.body_plan, BodyPlan::Buffer { .. })
                    && !request.body_ready
                    && !request.complete
                    && request.view.is_none()
            })
            .count()
    }

    /// How many requests are held at their head, waiting for the `REQ_END` that
    /// proves their body empty (`R12`).
    ///
    /// A request in this state has not been dispatched and holds no body byte,
    /// but a peer is keeping its stream open, so it takes the same
    /// `queue_size` allowance a half-collected body does: [`Scheduler::begin_raw`]
    /// answers one over that with `503 queue full` instead of parking it.
    pub(super) fn awaiting_end_count(&self) -> usize {
        self.requests
            .values()
            .filter(|request| {
                !matches!(request.body_plan, BodyPlan::Buffer { .. })
                    && !request.body_ready
                    && !request.complete
                    && request.view.is_none()
            })
            .count()
    }
}
