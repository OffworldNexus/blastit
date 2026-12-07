//! When the scheduler wakes up next, and the pump that runs after every event.

use super::*;

impl Scheduler {
    /// When the scheduler must wake up next, if ever.
    pub(super) fn next_deadline(&self) -> Option<Instant> {
        let mut next: Option<Instant> = None;
        let mut take = |at: Instant| {
            next = Some(match next {
                Some(current) => current.min(at),
                None => at,
            });
        };
        for stream_id in self.queue.ids() {
            // No limit (`FirstViewBound::Unbounded`) means no wake-up either.
            let due = self
                .requests
                .get(&stream_id)
                .and_then(|request| request.queued_since)
                .and_then(|since| {
                    self.queue_limit(stream_id)
                        .and_then(|limit| since.checked_add(limit))
                });
            if let Some(at) = due {
                take(at);
            }
        }
        // A structured body still being collected, and an unrouted `--learn`
        // request waiting for the single fallback slot, both age the same way.
        for request in self.requests.values() {
            let due = request
                .queued_since
                .filter(|_| !request.body_ready)
                .and_then(|since| since.checked_add(self.cfg.queue_timeout));
            if let Some(at) = due {
                take(at);
            }
        }
        // Dev prototype (#614): a decided page is written when its grace ends.
        if let Some(at) = self.dev.due_at() {
            take(at);
        }
        for stream_id in &self.learn_fallback_queue {
            let due = self
                .requests
                .get(stream_id)
                .and_then(|request| request.queued_since)
                .and_then(|since| since.checked_add(self.cfg.queue_timeout));
            if let Some(at) = due {
                take(at);
            }
        }
        for request in self.requests.values() {
            if request.slots
                && !request.timed_out
                && let Some(deadline) = request.deadline
            {
                take(deadline);
            }
        }
        // A view on its way out — init reported it gone, or it
        // answered `DONE { Bailed }` — whose `view.chan` has not
        // closed yet is failed when this elapses.
        for pool in self.pools.values() {
            if let Some((_, deadline)) = pool.spawning {
                // A `SPAWN` nobody answers is freed when this elapses (§4.7).
                take(deadline);
            }
            for view in pool.views.values() {
                if let Some(leaving) = view.leaving_at() {
                    take(leaving + self.cfg.request_timeout);
                }
            }
        }
        if !self.cfg.idle_timeout.is_zero() {
            for view in self.pools.values().flat_map(|pool| pool.views.values()) {
                if view.ready
                    && view.inflight == 0
                    && let Some(since) = view.idle_since
                {
                    take(since + self.cfg.idle_timeout);
                }
            }
        }
        for until in self.backoff.values() {
            take(*until);
        }
        if self.draining
            && let Some(deadline) = self.drain_deadline
        {
            take(deadline);
        }
        // ADR-0018 point 7: an idle view's unowned CPU is read once, when its debt
        // TTL elapses.
        for pool in self.pools.values() {
            for view in pool.views.values() {
                let checked = self
                    .view_cpu
                    .get(&view.key)
                    .and_then(|cpu| cpu.unowned_checked);
                if view.ready
                    && view.inflight == 0
                    && let Some(since) = view.idle_since
                    && checked != Some(since)
                {
                    // A TTL too long to add to the clock is never due.
                    if let Some(at) = since.checked_add(self.cfg.fair.debt_ttl) {
                        take(at);
                    }
                }
            }
        }
        // §8 Sizing: the memory watermark is checked on its own cadence.
        if let Some(at) = self.memory_check_at {
            take(at);
        }
        // D5: so is the fair queue's collection of idle flows.
        if let Some(at) = self.next_gc {
            take(at);
        }
        next
    }

    /// Everything that is time-based, after any event: queue timeouts, work to
    /// dispatch, request timeouts, and retirements.
    pub(super) fn pump(&mut self) -> Result<(), SchedulerError> {
        let now = Instant::now();
        self.backoff.retain(|_, until| *until > now);
        self.expire_spawns();
        self.expire_queue()?;
        self.expire_ws()?;
        self.expire_http_debt()?;
        self.reject_unserved(false)?;
        self.pump_learn_fallback()?;
        self.dispatch_queued()?;
        self.flush_dev_pages()?;
        self.expire_requests()?;
        self.expire_exited_views();
        self.expire_unowned(now)?;
        self.retire_finished_views()?;
        self.check_memory()?;
        self.collect_flows(now);
        Ok(())
    }

    /// Collects the fair queue's idle flows (D5), at most once per
    /// [`FAIR_GC_INTERVAL`].
    ///
    /// A flow's own request end collects it, so this is only the sweep for a
    /// flow whose last request ended while the queue stayed busy: without it,
    /// the tables would grow with the number of clients that have ever
    /// connected.
    pub(super) fn collect_flows(&mut self, now: Instant) {
        let Some(at) = self.next_gc else {
            return;
        };
        if now < at {
            return;
        }
        // Count from now, so a scheduler that was busy for several intervals
        // cannot sweep several times in a row.
        self.next_gc = Some(now + FAIR_GC_INTERVAL);
        self.queue.gc(now);
    }
}
