//! Charging and collection: what a finished request is charged, and the sweep
//! that collects flows with nothing left to serve.

use std::time::Instant;

use super::flow::{Cost, touch_root};
use super::key::FlowRef;
use super::queue::FairQueue;

impl FairQueue {
    /// Charge a flow for one request (see [`Cost`]).
    ///
    /// The charge is capped one `BLASTIT_FQ_MAX_DEBT` ahead of each level, so
    /// no flow can buy an unbounded future just by being slow.
    pub(crate) fn debit(&mut self, flow: &FlowRef, cost: Cost, now: Instant) {
        let max_debt = self.cfg.max_debt_ns();
        let cap = self.v.saturating_add(max_debt);
        let Some(outer_flow) = self.outers.get_mut(&flow.outer) else {
            return;
        };
        let inner_cap = outer_flow.v.saturating_add(max_debt);
        if let Some(inner_flow) = outer_flow.inners.get_mut(&flow.inner) {
            inner_flow.used = inner_flow.used.saturating_add(cost.0).min(inner_cap);
            inner_flow.last_active = now;
        }
        outer_flow.used = outer_flow.used.saturating_add(cost.0).min(cap);
        outer_flow.last_active = now;

        // Both levels changed, so every ordered set this flow appears in is
        // re-keyed. Only routes it actually has work for are in them.
        let routes: Vec<u32> = outer_flow.backlog.keys().copied().collect();
        for route in &routes {
            outer_flow.touch(*route, flow.inner);
        }
        let updated: Vec<(u32, bool)> = routes
            .iter()
            .map(|route| (*route, outer_flow.backlog.contains_key(route)))
            .collect();
        let used = outer_flow.used;
        for (route, has_work) in updated {
            touch_root(&mut self.root_backlog, route, flow.outer, has_work, used);
        }
    }

    /// One request of this flow ended: it may leave the tables now.
    ///
    /// A flow is collected when it has nothing queued, nothing in flight, and
    /// has either caught up with its level's virtual time or been idle for
    /// `BLASTIT_FQ_DEBT_TTL`. Until then its debt keeps it behind the others,
    /// which is the point of charging it.
    pub(crate) fn release(&mut self, flow: FlowRef, now: Instant) {
        let ttl = self.cfg.debt_ttl;
        let v = self.v;
        let mut drop_inner = false;
        let mut drop_outer = false;
        if let Some(outer_flow) = self.outers.get_mut(&flow.outer) {
            outer_flow.in_flight = outer_flow.in_flight.saturating_sub(1);
            let outer_v = outer_flow.v;
            if let Some(inner_flow) = outer_flow.inners.get_mut(&flow.inner) {
                inner_flow.in_flight = inner_flow.in_flight.saturating_sub(1);
            }
            drop_inner = outer_flow
                .inners
                .get(&flow.inner)
                .is_some_and(|inner_flow| {
                    inner_flow.idle()
                        && inner_flow.in_flight == 0
                        && (budget_reached(outer_v, inner_flow.used)
                            || now.duration_since(inner_flow.last_active) > ttl)
                });
            if drop_inner && outer_flow.inners.remove(&flow.inner).is_some() {
                self.inner_count = self.inner_count.saturating_sub(1);
            }
            if drop_inner {
                let routes: Vec<u32> = outer_flow.backlog.keys().copied().collect();
                for route in &routes {
                    outer_flow.touch(*route, flow.inner);
                }
            }
            drop_outer = outer_flow.inners.is_empty()
                && outer_flow.in_flight == 0
                && !outer_flow.backlogged()
                && (budget_reached(v, outer_flow.used)
                    || now.duration_since(outer_flow.last_active) > ttl);
        }
        if drop_outer {
            self.outers.remove(&flow.outer);
            if self.overflow_outer == Some(flow.outer) {
                self.overflow_outer = None;
            }
        }
        if drop_inner || drop_outer {
            self.refresh_root();
        }
    }

    /// Prune every root backlog entry whose outer flow is gone or has nothing
    /// left for that route.
    fn refresh_root(&mut self) {
        let mut empty: Vec<u32> = Vec::new();
        for (route, set) in &mut self.root_backlog {
            set.retain(|(_, key)| {
                self.outers
                    .get(key)
                    .is_some_and(|outer_flow| outer_flow.backlog.contains_key(route))
            });
            if set.is_empty() {
                empty.push(*route);
            }
        }
        for route in empty {
            self.root_backlog.remove(&route);
        }
    }

    /// Collect every flow that may be collected now.
    ///
    /// [`FairQueue::release`] does this for the flow of the request that just
    /// ended; this is the sweep for a flow whose last request ended long ago
    /// while the queue stayed busy.
    pub(crate) fn gc(&mut self, now: Instant) {
        let v = self.v;
        let ttl = self.cfg.debt_ttl;
        let mut dead_outers = Vec::new();
        for (outer_key, outer_flow) in &mut self.outers {
            let dead_inners: Vec<u64> = outer_flow
                .inners
                .iter()
                .filter(|(_, inner_flow)| {
                    inner_flow.idle()
                        && inner_flow.in_flight == 0
                        && (budget_reached(outer_flow.v, inner_flow.used)
                            || now.duration_since(inner_flow.last_active) > ttl)
                })
                .map(|(inner_key, _)| *inner_key)
                .collect();
            for inner_key in dead_inners {
                if outer_flow.inners.remove(&inner_key).is_some() {
                    self.inner_count = self.inner_count.saturating_sub(1);
                    let routes: Vec<u32> = outer_flow.backlog.keys().copied().collect();
                    for route in &routes {
                        outer_flow.touch(*route, inner_key);
                    }
                }
            }
            if outer_flow.inners.is_empty()
                && outer_flow.in_flight == 0
                && !outer_flow.backlogged()
                && (budget_reached(v, outer_flow.used)
                    || now.duration_since(outer_flow.last_active) > ttl)
            {
                dead_outers.push(*outer_key);
            }
        }
        if dead_outers.is_empty() {
            return;
        }
        for outer_key in dead_outers {
            self.outers.remove(&outer_key);
            if self.overflow_outer == Some(outer_key) {
                self.overflow_outer = None;
            }
        }
        self.refresh_root();
    }
}

/// Whether a flow has caught up with its level's virtual time.
fn budget_reached(level_v: u64, used: u64) -> bool {
    level_v >= used
}
