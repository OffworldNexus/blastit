//! Retiring view processes: the finished ones, the ones a reload marked stale,
//! and the reload itself.

use super::*;

impl Scheduler {
    /// Retires what is finished: a worker over `BLASTIT_VIEW_MAX_REQUESTS` with
    /// nothing in flight, one a reload marked stale, or one idle for
    /// `BLASTIT_VIEW_IDLE_TIMEOUT` (§2.4).
    ///
    /// Every rule is per process now, so a burst's extras are the ones that go
    /// and a route keeps whatever its load needs.
    pub(super) fn retire_finished_views(&mut self) -> Result<(), SchedulerError> {
        let now = Instant::now();
        let mut victims: Vec<(ViewKey, RetireReason)> = Vec::new();
        for view in self.pools.values().flat_map(|pool| pool.views.values()) {
            if !view.ready || view.inflight > 0 {
                continue;
            }
            if view.stopping {
                victims.push((view.key, RetireReason::MaxRequests));
                continue;
            }
            if let Some(reason) = view.stale.clone() {
                // A reload arrived while this worker was busy: its last request
                // is `DONE`, so it can go now (§4.6).
                victims.push((view.key, reason));
                continue;
            }
            if !self.cfg.idle_timeout.is_zero()
                && let Some(since) = view.idle_since
                && now.duration_since(since) >= self.cfg.idle_timeout
            {
                victims.push((view.key, RetireReason::Idle));
            }
        }
        for (key, reason) in victims {
            self.retire(key, reason)?;
        }
        Ok(())
    }

    /// Retires one view process: fail what it owes, ask init to kill it, and
    /// keep its slots until it is gone (§2.4).
    ///
    /// A key the pool no longer holds is a no-op: a retired worker's channel
    /// closes too, and that is not a second retirement. `pending_ready` is
    /// released here for a worker that never became `READY`, so a pool that
    /// retires a fork before its `READY` does not keep the route's growth
    /// waiting for a heap copy that no longer exists (§4.6).
    pub(super) fn retire(
        &mut self,
        key: ViewKey,
        reason: RetireReason,
    ) -> Result<(), SchedulerError> {
        let held = self
            .pools
            .get(&key.route)
            .and_then(|pool| pool.views.get(&key.pid))
            .is_some_and(|view| view.key == key);
        if !held {
            return Ok(());
        }
        let affected: Vec<u32> = self
            .dispatch
            .iter()
            .filter(|((view, _), _)| *view == key)
            .map(|(_, stream_id)| *stream_id)
            .collect();
        for stream_id in &affected {
            self.fail_request(*stream_id, Outcome::ViewDied, 502)?;
        }
        let removed = self
            .pools
            .get_mut(&key.route)
            .and_then(|pool| pool.views.remove(&key.pid));
        let Some(view) = removed else {
            return Ok(());
        };
        if !view.ready
            && let Some(pool) = self.pools.get_mut(&key.route)
        {
            pool.pending_ready = pool.pending_ready.saturating_sub(1);
        }
        // Dropping the queue ends the writer task, which closes the
        // scheduler's end of this view's channel.
        drop(view.out);
        // §2.4/§8 Sizing: a route must not be forked again immediately after a
        // retirement that was not about its own work. A worker retired for
        // memory pressure would otherwise be respawned by the very next request
        // and copy the same heap back, which is the retire-then-respawn thrash
        // §8 Sizing warns about. Retiring a worker that has served, or one a
        // reload invalidated, is not rate-limited: the first is ordinary LRU
        // work, and the second is what grows a fresh worker for the requests
        // already waiting (§4.7).
        if matches!(reason, RetireReason::MemoryPressure) {
            self.backoff
                .insert(key.route, Instant::now() + self.cfg.spawn_backoff);
        }
        let route_id = u32::try_from(key.route).unwrap_or(u32::MAX);
        self.ctl_push(Ctl::Retire {
            route: route_id,
            pid: key.pid,
            reason: reason.as_str().to_string(),
        })?;
        self.emit_retired(key, &reason);
        self.forget_if_idle(key.route);
        Ok(())
    }

    /// Kills a pid the pool does not hold.
    ///
    /// [`Scheduler::retire`] cannot: it is a no-op for a key with no live
    /// `View`, and this process must be killed or it keeps its route's uid and
    /// socket directory. No `process.retired` event is emitted: the decision was
    /// not about a worker the scheduler owns, and the `Exited` that follows is
    /// the event.
    pub(super) fn retire_unheld(
        &mut self,
        key: ViewKey,
        reason: RetireReason,
    ) -> Result<(), SchedulerError> {
        let live = self
            .pools
            .get(&key.route)
            .and_then(|pool| pool.views.get(&key.pid))
            .is_some_and(|view| view.key == key);
        if live {
            return self.retire(key, reason);
        }
        self.ctl_push(Ctl::Retire {
            route: u32::try_from(key.route).unwrap_or(u32::MAX),
            pid: key.pid,
            reason: reason.as_str().to_string(),
        })
    }

    /// `RELOAD`: retire every idle (or not-yet-ready) worker of every route,
    /// mark the busy ones stale, and make each route's in-flight `SPAWN` stale
    /// by epoch (§4.6).
    ///
    /// One transaction over every pool: a save must never leave one worker of a
    /// route serving the old code beside a fresh one. `admits` already refuses a
    /// stale worker, so a busy one takes no new request; it retires at `DONE`
    /// through [`Scheduler::retire_finished_views`]. Nothing here cools a route
    /// down, so the queued requests stay queued and the next pump's `grow` forks
    /// a fresh worker for them.
    pub(super) fn reload(&mut self) -> Result<(), SchedulerError> {
        self.reload_epoch = self.reload_epoch.wrapping_add(1);
        self.reload_pending = true;
        let keys: Vec<(ViewKey, bool)> = self
            .pools
            .values()
            .flat_map(|pool| pool.views.values())
            .filter(|view| view.stale.is_none())
            .map(|view| (view.key, view.ready && view.inflight > 0))
            .collect();
        for (key, busy) in keys {
            if !busy {
                self.retire(key, RetireReason::Reload)?;
            } else if let Some(view) = self.view_mut(key) {
                view.stale = Some(RetireReason::Reload);
            }
        }
        Ok(())
    }
}
