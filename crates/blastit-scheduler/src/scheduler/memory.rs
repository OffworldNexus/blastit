//! Memory supervision and §8 Sizing: the high watermark, the derived view cap
//! and its measurement from the cost each view process actually adds.

use super::*;

/// One §8 Sizing memory sample: the aggregate usage, and how many views had
/// sent `READY` when it was taken.
///
/// The difference between two samples is the memory one more view process
/// cost, which is the divisor §8's derived cap should have used all along.
#[derive(Debug, Clone, Copy)]
pub(super) struct MemSample {
    /// Aggregate usage in bytes.
    pub(super) used: u64,
    /// Views that had sent `READY`.
    pub(super) views: u32,
}
impl Scheduler {
    /// Retires one idle view when aggregate memory is above
    /// `BLASTIT_MEM_HIGH_WATERMARK` (§8 Sizing, §9.2 #10).
    ///
    /// One process per check and never one with a request in flight: the point
    /// is to give memory back, not to fail a request. With nothing idle the
    /// check does nothing, and the next one — `memory_check_interval` later —
    /// tries again.
    pub(super) fn check_memory(&mut self) -> Result<(), SchedulerError> {
        let now = Instant::now();
        let Some(at) = self.memory_check_at else {
            return Ok(());
        };
        if now < at {
            return Ok(());
        }
        // Count from now, so a scheduler that was busy for several intervals
        // cannot burst through a backlog and retire several views in a row.
        self.memory_check_at = Some(now + self.cfg.memory_check_interval);
        let Some(watermark) = self.cfg.mem_high_watermark_bytes else {
            return Ok(());
        };
        let Some(usage) = self.memory_now() else {
            return Ok(());
        };
        if usage <= watermark {
            return Ok(());
        }
        let Some(victim) = self.oldest_idle_view() else {
            return Ok(());
        };
        self.retire(victim, RetireReason::MemoryPressure)
    }

    /// The idle view that has gone unused the longest, which is the one memory
    /// pressure retires first (§8 Sizing: "oldest-first").
    ///
    /// A view with a request in flight is never a candidate; every worker of
    /// every route is, so a burst gives one process back at a time.
    pub(super) fn oldest_idle_view(&self) -> Option<ViewKey> {
        self.pools
            .values()
            .flat_map(|pool| pool.views.values())
            .filter(|view| view.ready && view.inflight == 0 && view.leaving_at().is_none())
            .min_by_key(|view| view.last_used)
            .map(|view| view.key)
    }

    /// Reads the machine's aggregate memory usage, if it can be read (§9.2 #10).
    pub(super) fn read_memory(&self) -> Option<u64> {
        self.cfg
            .memory_usage
            .as_ref()
            .and_then(|probe| probe.read())
    }

    /// Reads the probe now, and keeps the reading for the next
    /// [`Scheduler::memory`] call.
    pub(super) fn memory_now(&mut self) -> Option<u64> {
        let usage = self.read_memory();
        self.mem_reading = Some((Instant::now(), usage));
        usage
    }

    /// The aggregate usage in bytes, re-read only when the cached reading is
    /// older than `memory_check_interval`.
    ///
    /// §8 Sizing samples memory on that cadence anyway, and a spawn that is
    /// refused for memory is retried on every pump: without the cache a busy
    /// scheduler would read the probe per event rather than per check.
    pub(super) fn memory(&mut self) -> Option<u64> {
        if let Some((at, usage)) = self.mem_reading
            && at.elapsed() < self.cfg.memory_check_interval
        {
            return usage;
        }
        self.memory_now()
    }

    /// Whether aggregate usage is above `BLASTIT_MEM_HIGH_WATERMARK` (§8
    /// Sizing). Memory that cannot be read is not pressure.
    pub(super) fn above_watermark(&mut self) -> bool {
        let Some(watermark) = self.cfg.mem_high_watermark_bytes else {
            return false;
        };
        self.memory().is_some_and(|usage| usage > watermark)
    }

    /// Takes §8 Sizing's derived view cap (§8 Sizing, §9.2 #10).
    ///
    /// §8 asks for the cap to come from the usage *after preload*, and that
    /// moment is not when the scheduler starts: init forks every view from its
    /// supervision loop, which begins only once `BLASTIT_APP`,
    /// `BLASTIT_PRELOAD` and `BLASTIT_WARMUP` have been imported (§4), and the
    /// scheduler itself is forked before CPython exists. So the cap is taken
    /// twice:
    ///
    /// * `after_preload: false`, from [`Scheduler::start`], so the eager or
    ///   preforked burst obeys the cap it can already see rather than forking
    ///   everything the manifest names;
    /// * `after_preload: true`, at the first `SPAWNED` — the first proof the
    ///   preloaded heap is part of the reading — which replaces it, and which
    ///   also gives [`Scheduler::measure_view_memory`] the baseline it counts
    ///   the measured cost per view from.
    ///
    /// A reading that cannot be taken leaves the cap unset, which §8 asks for.
    pub(super) fn derive_view_cap(&mut self, after_preload: bool) {
        if self.cfg.max_view_processes.is_some()
            || self.measured_view_mem.is_some()
            || (self.derived_view_cap.is_some() && (self.derived_after_preload || !after_preload))
        {
            return;
        }
        let Some(total) = self.cfg.mem_total_bytes else {
            return;
        };
        let Some(used) = self.memory_now() else {
            return;
        };
        if after_preload {
            // §8 Sizing: this reading is the `used` every later derivation
            // starts from, and the baseline the measured cost is counted
            // against.
            self.preload_used = Some(used);
            self.mem_sample = Some(MemSample { used, views: 0 });
        }
        self.derived_view_cap = Some(derived_view_cap(total, used, self.cfg.view_mem_estimate));
        self.derived_after_preload = after_preload;
    }

    /// §8 Sizing: measures what one more view process costs, from the rise in
    /// aggregate usage per view that came up, and re-derives the cap from it.
    ///
    /// Measured cost is the number §8 Sizing's default was always missing: each
    /// view copies most of the preloaded heap (about 135 MiB under gVisor on
    /// CPython 3.14, against a `BLASTIT_VIEW_MEM_ESTIMATE` of 32 MiB), so a cap
    /// derived from the configured estimate bounds nothing at all. The estimate
    /// is a moving average clamped to at least the configured one: a machine
    /// that measures nothing keeps the operator's number, and one that measures
    /// more than that gets the cap that fits.
    ///
    /// Nothing happens when `BLASTIT_MAX_VIEW_PROCESSES` is set (§8 only
    /// derives the default), when the machine's memory cannot be read, or
    /// before the first `SPAWNED` gave a baseline to measure against.
    pub(super) fn measure_view_memory(&mut self) {
        if self.cfg.max_view_processes.is_some() || self.cfg.mem_total_bytes.is_none() {
            return;
        }
        let Some(usage) = self.memory_now() else {
            return;
        };
        let views = self.ready_view_count();
        let Some(previous) = self.mem_sample else {
            self.mem_sample = Some(MemSample { used: usage, views });
            return;
        };
        if views <= previous.views || usage <= previous.used {
            // Nothing to learn: no view came up since the last sample, or the
            // machine gave memory back rather than spending it. The sample
            // point still moves forward.
            self.mem_sample = Some(MemSample {
                used: usage.max(previous.used),
                views: views.max(previous.views),
            });
            return;
        }
        let added = u64::from(views - previous.views);
        let per_view = ((usage - previous.used) / added).max(self.cfg.view_mem_estimate);
        self.measured_view_mem = Some(match self.measured_view_mem {
            Some(previous) => (previous + per_view) / 2,
            None => per_view,
        });
        self.mem_sample = Some(MemSample { used: usage, views });
        self.derive_measured_cap();
    }

    /// The views that have sent `READY`, which is how many heap copies exist.
    ///
    /// Kept as the denominator of the measurement on purpose: a worker forked
    /// but not yet `READY` is not counted, so the rise it caused is attributed
    /// to the next sample and the per-view cost is *over*-estimated — the cap
    /// lands lower than it could, never higher.
    pub(super) fn ready_view_count(&self) -> u32 {
        u32::try_from(
            self.pools
                .values()
                .flat_map(|pool| pool.views.values())
                .filter(|view| view.ready)
                .count(),
        )
        .unwrap_or(u32::MAX)
    }

    /// Re-derives §8 Sizing's cap from the measured cost per view, and reports
    /// the pair when it changed.
    pub(super) fn derive_measured_cap(&mut self) {
        let (Some(total), Some(used), Some(estimate)) = (
            self.cfg.mem_total_bytes,
            self.preload_used,
            self.measured_view_mem,
        ) else {
            return;
        };
        let cap = derived_view_cap(total, used, estimate);
        self.derived_view_cap = Some(cap);
        self.derived_after_preload = true;
        if self.reported_cap != Some((estimate, cap)) {
            self.reported_cap = Some((estimate, cap));
            self.emit_cap(estimate, cap);
        }
    }

    /// Emits `process.cap` (§8.1): the measured cost per view and the cap it
    /// buys. Only ever emitted when one of the two changes.
    pub(super) fn emit_cap(&mut self, estimate: u64, cap: u32) {
        let event = Event::now(
            Component::Scheduler,
            EventKind::ProcessCap(ProcessCap::new(estimate, cap)),
        );
        (self.emit)(event);
    }

    /// The live view process cap in force: `BLASTIT_MAX_VIEW_PROCESSES`, or the
    /// §8 derived default once it has been measured.
    pub(super) fn view_cap(&self) -> Option<u32> {
        self.cfg.max_view_processes.or(self.derived_view_cap)
    }
}
