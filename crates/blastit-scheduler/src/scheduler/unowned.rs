//! The view's unowned CPU budget, `U` (ADR-0018 point 7): the CPU a view's process
//! spent that no flow has been charged for. The kernel is authoritative for the
//! total `K`, so `U = K − paid` belongs to the view and never to a client flow. A
//! close charges only what its own report adds ([`cost::kernel_closing_ns`]), so
//! the rest of `K` stays here, and `U` only recycles the view. `K` is read at a
//! close and once when an idle view's debt TTL elapses, never on a timer. Only a
//! bailout, which retires its view right after, charges a flow the remainder; an
//! unreadable `K` charges the wall-time ceiling instead.

use super::*;

/// The `reason` a production view is recycled with when it held CPU past the cap
/// with no request open.
const CPU_WITHOUT_REQUEST: &str = "cpu_without_request";

impl Scheduler {
    /// Acts on each view whose unowned CPU is past `BLASTIT_FQ_MAX_DEBT` once it
    /// has been idle for `BLASTIT_FQ_DEBT_TTL`.
    ///
    /// A view with a stream open is never looked at: its CPU still waits for that
    /// stream's next send or close. Each idle period is read once, when its TTL
    /// elapses, so one kernel read decides. A production view is recycled, and
    /// `process.unowned` names it. In `dev`, where Vite's own watcher is expected
    /// to spend CPU, the event only warns. A TTL too long to add to the clock is
    /// never due.
    pub(super) fn expire_unowned(&mut self, now: Instant) -> Result<(), SchedulerError> {
        let ttl = self.cfg.fair.debt_ttl;
        let due: Vec<(ViewKey, Instant)> = self
            .pools
            .values()
            .flat_map(|pool| pool.views.values())
            .filter(|view| view.ready && view.inflight == 0)
            .filter_map(|view| {
                let since = view.idle_since?;
                let due_at = since.checked_add(ttl)?;
                let checked = self
                    .view_cpu
                    .get(&view.key)
                    .and_then(|cpu| cpu.unowned_checked);
                (due_at <= now && checked != Some(since)).then_some((view.key, since))
            })
            .collect();
        let cap = nanos(self.cfg.fair.max_debt);
        let production = self.cfg.production;
        for (key, since) in due {
            self.view_cpu.entry(key).or_default().unowned_checked = Some(since);
            let Some(kernel) = self.kernel_total(key) else {
                continue;
            };
            let paid = self.view_cpu.get(&key).map_or(0, |cpu| cpu.paid);
            let unowned = kernel.saturating_sub(paid);
            if unowned < cap {
                continue;
            }
            let action = if production {
                UnownedAction::Recycled
            } else {
                UnownedAction::Warned
            };
            self.emit_unowned(key, unowned, cap, action);
            if production {
                self.retire(key, RetireReason::Other(CPU_WITHOUT_REQUEST.to_string()))?;
            }
        }
        Ok(())
    }

    /// Emits `process.unowned` for view `key`.
    fn emit_unowned(&mut self, key: ViewKey, unowned_ns: u64, cap_ns: u64, action: UnownedAction) {
        let info = ProcessUnowned::new(key.pid, unowned_ns, cap_ns, action);
        let mut event = Event::now(Component::Scheduler, EventKind::ProcessUnowned(info));
        if let Some(route) = self.routes.get(key.route) {
            event = event.with_route(route.name.clone());
        }
        (self.emit)(event);
    }
}
