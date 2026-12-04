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
        let retry_after = retry_after_seconds(self.cfg.queue_timeout);
        if self.draining {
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
        if self.draining {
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
