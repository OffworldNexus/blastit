//! The `SPAWN`s a reload cycle holds (#545).
//!
//! While a cycle may replace this image, init does not fork a view for a `SPAWN`: it
//! holds it, because a refusal would reach the scheduler as a failed fork (a warning
//! and a backoff) for a route that failed nothing, and because a fork now would fork
//! the old pre-fork heap after the reload. A held route is forked once the old
//! topology serves again, or dropped with this image when the cycle execs.

use super::Supervisor;

impl<'a> Supervisor<'a> {
    /// Holds a `SPAWN` for `route` while a cycle drains (one per route is enough).
    pub(super) fn hold_spawn(&mut self, route: u32) {
        if !self.held_spawns.contains(&route) {
            self.held_spawns.push(route);
        }
    }

    /// Forks the `SPAWN`s a cycle held, once the old topology serves again: no reload
    /// is draining, no cycle is in progress and no probe is checking a save. An
    /// abandoned drain whose one retry is also refused or abandoned ends here, and so
    /// does a refused check. A retry that is still checking or draining keeps them
    /// held, since its `Ctl::Reload` would retire a view forked now.
    ///
    /// A shutdown does not hold them back: each resumed `SPAWN` goes through
    /// [`Supervisor::spawn`] like a fresh one. `Drain` forks it while `ctl.chan` is
    /// open; `Terminate`, or a closed `ctl.chan`, refuses it (`EXITED` with pid 0)
    /// instead of forking a view the drain would not reach.
    pub(super) fn resume_held_spawns_when_idle(&mut self) {
        if self.reloading
            || self.cycle.is_some()
            || self.probe.is_some()
            || self.held_spawns.is_empty()
        {
            return;
        }
        let held = std::mem::take(&mut self.held_spawns);
        // While the last checked save did not load, a held route would fork the broken app.
        // Each held `SPAWN` is answered as one that could not be honoured, which frees the
        // scheduler's slot; the next `DEV_OK` and reload serve the app from fresh views (#643).
        if self.dev_broken {
            for route in held {
                self.send_spawn_refused(route);
            }
            return;
        }
        for route in held {
            self.spawn(route);
        }
    }
}
