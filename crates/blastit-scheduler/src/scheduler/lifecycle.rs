//! Construction, startup and the end of a run.

use super::*;

impl Scheduler {
    /// A scheduler with nothing in flight.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        cfg: SchedulerConfig,
        routes: Vec<RouteInfo>,
        table: RoutingTable,
        emit: Emit,
        http_out: Outbound,
        view_in: mpsc::Sender<ViewIn>,
        ctl_out: Outbound,
        #[cfg(feature = "static")] mounts: MountTable,
        #[cfg(feature = "static")] mount_roots: Vec<Arc<StaticRoot>>,
        #[cfg(feature = "static")] static_in: mpsc::Sender<StaticRead>,
    ) -> Self {
        let script_name = cfg.script_name.as_deref().and_then(normalize_script_name);
        let fair_queuing = cfg.fair_queuing;
        let queue = Admission::new(fair_queuing, cfg.fair.clone());
        // §8 Sizing: the watermark is watched on a timer, so the scheduler only
        // schedules it when it has something to watch.
        let memory_check_at = cfg
            .watches_memory()
            .then(|| Instant::now() + cfg.memory_check_interval);
        Self {
            cfg,
            routes,
            table,
            emit,
            http_out,
            view_in,
            ctl_out,
            #[cfg(feature = "static")]
            mounts,
            #[cfg(feature = "static")]
            mount_roots,
            #[cfg(feature = "static")]
            static_in,
            script_name,
            started: Instant::now(),
            counter: 0,
            requests: HashMap::new(),
            queue,
            learn_fallback_busy: false,
            learn_fallback_queue: VecDeque::new(),
            pools: HashMap::new(),
            reload_epoch: 0,
            dispatch: HashMap::new(),
            view_cpu: HashMap::new(),
            slots: 0,
            backoff: HashMap::new(),
            lru: 0,
            draining: false,
            drain_deadline: None,
            reload_drain: false,
            reload_pending: false,
            ws_closing: BTreeSet::new(),
            next_gc: fair_queuing.then(|| Instant::now() + FAIR_GC_INTERVAL),
            derived_view_cap: None,
            derived_after_preload: false,
            preload_used: None,
            mem_sample: None,
            measured_view_mem: None,
            reported_cap: None,
            mem_reading: None,
            memory_check_at,
            http_closed: false,
            dropped: 0,
            dev: Default::default(),
        }
    }

    /// A fresh `request_id`: sixteen hex characters, the low 32 bits of the
    /// milliseconds since the scheduler started plus the low 32 bits of a
    /// request counter (§8.1 leaves the format open; this is unique for the
    /// life of the process).
    pub(super) fn next_request_id(&mut self) -> String {
        self.counter = self.counter.wrapping_add(1);
        let millis = u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        format!(
            "{:08x}{:08x}",
            (millis & 0xffff_ffff) as u32,
            (self.counter & 0xffff_ffff) as u32
        )
    }

    /// Spawns the views that must exist at startup: every preforked route, and
    /// every route when `BLASTIT_VIEW_SPAWN=eager` (§2.4, §6).
    ///
    /// §8 Sizing: the derived cap is taken first, so this burst obeys it too —
    /// init has not finished preloading yet, which is why
    /// [`Scheduler::derive_view_cap`] takes it again at the first `SPAWNED`.
    pub(super) fn start(&mut self) -> Result<(), SchedulerError> {
        self.derive_view_cap(false);
        let wanted: Vec<usize> = (0..self.routes.len())
            .filter(|route| self.cfg.eager_spawn || self.routes[*route].prefork)
            // Every route is a view now; a mount owns no uid and starts no
            // process (§9.2).
            .filter(|route| self.spawnable(*route))
            .collect();
        for route in wanted {
            self.grow(route, 1)?;
        }
        Ok(())
    }

    /// Whether a view for `route` can ever serve a request.
    ///
    /// Every route is a view now: a `static "<prefix>"` mount is the file's and
    /// owns no uid, and a mount miss always falls through to the view table
    /// (§9.2), so a route is spawnable exactly when it exists.
    pub(super) fn spawnable(&self, route: usize) -> bool {
        self.routes.get(route).is_some()
    }

    /// Whether the run is over.
    pub(super) fn done(&self) -> bool {
        if self.http_closed {
            return true;
        }
        if !self.draining {
            return false;
        }
        // A drained socket holds no slot, so `slots` alone would let the run end
        // before http has written its close. The sockets http still owes a
        // `WS_DISCONNECT` for are waited for, and the drain deadline bounds it.
        // A reload's queue is not waited for: it is handed back on the way out.
        let queue_idle = self.queue.is_empty() || self.reload_drain;
        let idle = self.slots == 0
            && queue_idle
            && self.learn_fallback_queue.is_empty()
            && !self.learn_fallback_busy
            && self.ws_closing.is_empty();
        let expired = match self.drain_deadline {
            Some(deadline) => Instant::now() >= deadline,
            None => true,
        };
        idle || expired
    }
}
