//! Timeouts: queued requests that waited too long, and dispatched requests
//! past their deadline.

use super::response::retry_after_seconds;
use super::*;

impl Scheduler {
    /// How long a queued request may wait before it is answered `503`, or `None`
    /// when it may wait for ever.
    ///
    /// `BLASTIT_QUEUE_TIMEOUT` bounds the wait for a worker. A request whose route is
    /// busy ([`Scheduler::route_busy`]: a ready view, and none admits a request now)
    /// waits for that view for `busy_queue_limit()`: the load limit of a `blastit dev`
    /// Node view, as its dispatched request does, else `BLASTIT_QUEUE_TIMEOUT`. A request
    /// queued for the global budget behind an idle ready view keeps `BLASTIT_QUEUE_TIMEOUT`.
    /// A request whose route has no ready view, but has one still starting (a `SPAWN` in flight, or a
    /// forked worker not yet `READY`), is waiting for the app's own start-up
    /// rather than for capacity, so it is bounded by the larger of
    /// `BLASTIT_QUEUE_TIMEOUT` and `BLASTIT_REQUEST_TIMEOUT` instead — or, under
    /// [`FirstViewBound::Unbounded`] (`blastit dev`), not at all.
    pub(super) fn queue_limit(&self, stream_id: u32) -> Option<Duration> {
        // A request already seen waiting on a busy route keeps that limit (`busy_queued`)
        // after the route frees: expiry runs before dispatch in each pump, and a view that
        // has just answered must not turn the wait it was granted into an immediate `503`.
        let request = self.requests.get(&stream_id);
        let route = request.and_then(|request| request.route);
        if request.is_some_and(|request| request.busy_queued) || self.route_busy(route) {
            return Some(self.busy_queue_limit());
        }
        let cold_start = route
            .and_then(|route| self.pools.get(&route))
            .is_some_and(|pool| {
                !pool.views.values().any(|view| view.ready)
                    && (pool.spawning.is_some() || pool.pending_ready > 0)
            });
        match (cold_start, self.cfg.first_view_bound) {
            (false, _) => Some(self.cfg.queue_timeout),
            (true, FirstViewBound::Bounded) => {
                Some(self.cfg.request_timeout.max(self.cfg.queue_timeout))
            }
            // A reload's replacement view is a held spawn, not a compile: the load
            // limit answers its requests `503` as it does everywhere else (#545).
            (true, FirstViewBound::Unbounded) if self.reload_pending => {
                Some(self.cfg.queue_timeout)
            }
            (true, FirstViewBound::Unbounded) => None,
        }
    }

    /// Whether `route` is busy: it has a ready view, and no ready view admits a request
    /// now. That is the test dispatch makes ([`Scheduler::has_dispatchable`]), so a view
    /// at its worker cap, or refusing work, is busy, while an idle ready view that only
    /// the global budget keeps from dispatching is not.
    pub(super) fn route_busy(&self, route: Option<usize>) -> bool {
        route.is_some_and(|route| {
            self.pools
                .get(&route)
                .is_some_and(|pool| pool.views.values().any(|view| view.ready))
                && !self.has_dispatchable(route)
        })
    }

    /// Marks every queued request whose route is busy, so that its reload hand-back
    /// keeps the busy limit (`Request::busy_queued`).
    fn mark_busy_queued(&mut self) {
        let busy: Vec<u32> = self
            .queue
            .ids()
            .into_iter()
            .filter(|stream_id| {
                let route = self
                    .requests
                    .get(stream_id)
                    .and_then(|request| request.route);
                self.route_busy(route)
            })
            .collect();
        for stream_id in busy {
            if let Some(request) = self.requests.get_mut(&stream_id) {
                request.busy_queued = true;
            }
        }
    }

    /// The wait of a queued request for a busy route: `cfg.busy_queue_limit` under
    /// [`FirstViewBound::Unbounded`] (`blastit dev` with a Node view), else
    /// `BLASTIT_QUEUE_TIMEOUT`, as production always has it.
    pub(super) fn busy_queue_limit(&self) -> Duration {
        match (self.cfg.first_view_bound, self.cfg.busy_queue_limit) {
            (FirstViewBound::Unbounded, Some(limit)) => limit,
            _ => self.cfg.queue_timeout,
        }
    }

    /// Rejects queued requests whose wait exceeded their [`Scheduler::queue_limit`].
    pub(super) fn expire_queue(&mut self) -> Result<(), SchedulerError> {
        let now = Instant::now();
        let timeout = self.cfg.queue_timeout;
        self.mark_busy_queued();
        let expired: Vec<(u32, Duration)> = self
            .queue
            .ids()
            .into_iter()
            .filter_map(|stream_id| {
                let since = self
                    .requests
                    .get(&stream_id)
                    .and_then(|request| request.queued_since)?;
                let limit = self.queue_limit(stream_id)?;
                (now.duration_since(since) >= limit).then_some((stream_id, limit))
            })
            .collect();
        for (stream_id, limit) in expired {
            let retry_after = retry_after_seconds(limit);
            self.queue.remove(stream_id);
            self.reject(
                stream_id,
                503,
                "Service Unavailable",
                "queue timeout\n",
                Outcome::QueueTimeout,
                Some(retry_after),
            )?;
        }
        // A structured body that never completes, and an unrouted `--learn`
        // request that never gets the single fallback slot, are bounded by the
        // same queue timeout.
        let retry_after = retry_after_seconds(timeout);
        let mut waiting: Vec<u32> = self
            .requests
            .values()
            .filter(|request| {
                !request.body_ready
                    && request
                        .queued_since
                        .is_some_and(|since| now.duration_since(since) >= timeout)
                    && request.view.is_none()
            })
            .map(|request| request.stream_id)
            .collect();
        waiting.extend(
            self.learn_fallback_queue
                .iter()
                .copied()
                .filter(|stream_id| {
                    self.requests
                        .get(stream_id)
                        .and_then(|request| request.queued_since)
                        .is_some_and(|since| now.duration_since(since) >= timeout)
                }),
        );
        for stream_id in waiting {
            self.learn_fallback_queue
                .retain(|queued| *queued != stream_id);
            self.queue.remove(stream_id);
            self.reject(
                stream_id,
                503,
                "Service Unavailable",
                "queue timeout\n",
                Outcome::QueueTimeout,
                Some(retry_after),
            )?;
        }
        Ok(())
    }

    /// Gives a `504` to every dispatched request past its timeout, and recycles
    /// a view with too many overdue threads (§2.4).
    ///
    /// A request whose response is already over — answered or cancelled — is
    /// only *marked* overdue: its answer has been sent, its outcome is final,
    /// and writing another frame for it would corrupt the stream. It still
    /// counts towards the view's stuck threads, because its thread is still
    /// alive.
    pub(super) fn expire_requests(&mut self) -> Result<(), SchedulerError> {
        let now = Instant::now();
        let expired: Vec<(u32, Option<(ViewKey, u32)>)> = self
            .requests
            .values()
            .filter_map(|request| {
                if !request.slots || request.timed_out {
                    return None;
                }
                if now < request.deadline? {
                    return None;
                }
                Some((request.stream_id, request.view))
            })
            .collect();
        let mut affected: Vec<ViewKey> = Vec::new();
        for (stream_id, view) in expired {
            let (complete, head_sent) = match self.requests.get(&stream_id) {
                Some(request) => (request.complete, request.head_sent),
                None => continue,
            };
            if let Some(request) = self.requests.get_mut(&stream_id) {
                request.timed_out = true;
            }
            if let Some((key, _)) = view {
                affected.push(key);
            }
            if complete {
                continue;
            }
            if head_sent {
                self.note_started_unreplaceable(stream_id);
                self.http_push(
                    stream_id,
                    Frame::RespAbort {
                        reason: "request timeout".to_string(),
                    },
                )?;
            } else {
                self.drop_held(stream_id);
                self.respond_5xx(
                    stream_id,
                    504,
                    "Gateway Timeout",
                    "gateway timeout\n",
                    None,
                    super::dev_page::Cause::Timeout,
                )?;
            }
            if let Some(request) = self.requests.get_mut(&stream_id) {
                request.complete = true;
                request.outcome = Outcome::Timeout;
            }
            self.mark_finished(stream_id);
            // The timeout answer is final now, so its charge must precede its
            // event: `emit_request` reports `charged_ns`, and the
            // request never pays the queue wait it spent before dispatch.
            self.charge(stream_id);
            self.emit_request(stream_id);
            if let Some((key, id)) = view {
                self.view_push(key, id, Frame::Cancel)?;
            } else {
                // A view-less request has no `DONE` coming. Its static slot is
                // handed back here, unless a read is parked on it: that read
                // cannot be cancelled, so its result releases the slot and the
                // descriptor (design §4.6).
                if self.static_read_parked(stream_id) {
                    continue;
                }
                self.release_static_slot(stream_id);
                self.release(stream_id);
            }
        }
        for key in affected {
            let overdue = self
                .requests
                .values()
                .filter(|request| {
                    request.view.map(|(view, _)| view) == Some(key) && request.timed_out
                })
                .count() as u32;
            if overdue > self.cfg.stuck_threads {
                self.retire(key, RetireReason::StuckThreads)?;
            }
        }
        Ok(())
    }
}
