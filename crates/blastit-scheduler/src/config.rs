//! Scheduler configuration (ARCHITECTURE.md §2.4, §8.2).
//!
//! Every field mirrors one environment variable, but the scheduler never reads
//! the environment: init parses `BLASTIT_*` in stage 1 and hands the values
//! over (ARCHITECTURE.md §4, §8.2). The defaults here are the documented
//! defaults of those variables.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use blastit_frame::{ClientIpConfig, Limits};
use blastit_manifest::StaticMount;

/// How long the scheduler waits before asking init for a view it just lost
/// (§2.4: "don't spin: back off before respawning the same route").
pub const SPAWN_BACKOFF: Duration = Duration::from_secs(1);

/// How often the fair queue's idle flows are collected (D5).
///
/// A flow's own request end collects it; this is the sweep for one whose last
/// request ended while the queue stayed busy, so the tables cannot grow with
/// the number of clients that have ever connected.
pub const FAIR_GC_INTERVAL: Duration = Duration::from_secs(1);

/// §2.4's default for `BLASTIT_FQ_QUANTUM`: the surplus a flow gains at each of
/// its turns, which is what it may spend before it has to wait.
pub const FQ_QUANTUM_DEFAULT: Duration = Duration::from_millis(20);

/// The shortest quantum the queue can use (§2.4). A zero quantum would never
/// make a debtor positive, so a shorter `BLASTIT_FQ_QUANTUM` is read as this.
pub const FQ_QUANTUM_FLOOR: Duration = Duration::from_millis(1);

/// §2.4's default for `BLASTIT_FQ_MAX_DEBT`: how far below zero one flow's
/// surplus may be charged.
pub const FQ_MAX_DEBT_DEFAULT: Duration = Duration::from_secs(5);

/// §2.4's default for `BLASTIT_FQ_DEBT_TTL`: how long an idle debtor is kept.
pub const FQ_DEBT_TTL_DEFAULT: Duration = Duration::from_secs(30);

/// §2.4's default for `BLASTIT_FQ_OUTER_MAX`.
pub const FQ_OUTER_MAX_DEFAULT: usize = 65_536;

/// §2.4's default for `BLASTIT_FQ_INNER_MAX_PER_OUTER`.
pub const FQ_INNER_MAX_PER_OUTER_DEFAULT: usize = 1_024;

/// §2.4's default for `BLASTIT_FQ_INNER_MAX`.
pub const FQ_INNER_MAX_DEFAULT: usize = 262_144;

/// §2.4's defaults for `BLASTIT_FQ_OUTER_PREFIX_V4` and `_V6`.
pub const FQ_OUTER_PREFIX_V4_DEFAULT: u8 = 24;
/// See [`FQ_OUTER_PREFIX_V4_DEFAULT`].
pub const FQ_OUTER_PREFIX_V6_DEFAULT: u8 = 56;

/// The headers `BLASTIT_FQ_INNER_HEADERS` hashes by default.
pub const FQ_INNER_HEADERS_DEFAULT: &[&str] = &[
    "user-agent",
    "accept-language",
    "sec-ch-ua",
    "sec-ch-ua-platform",
    "sec-ch-ua-mobile",
    "authorization",
];

/// The cookies `BLASTIT_FQ_INNER_COOKIES` hashes by default.
pub const FQ_INNER_COOKIES_DEFAULT: &[&str] = &["sessionid", "session"];

/// §2.4's fair-queuing knobs, mirroring the reference implementation's
/// `--fq-*` options (D5).
///
/// Every field has its own environment variable; the defaults here are §2.4's,
/// which are the reference implementation's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FairConfig {
    /// `BLASTIT_FQ_OUTER_PREFIX_V4`: how much of an IPv4 address an outer flow
    /// keeps.
    pub outer_prefix_v4: u8,
    /// `BLASTIT_FQ_OUTER_PREFIX_V6`: the same for IPv6.
    pub outer_prefix_v6: u8,
    /// `BLASTIT_FQ_OUTER_MAX`: outer flows per worker before the overflow flow
    /// takes over.
    pub outer_max: usize,
    /// `BLASTIT_FQ_INNER_MAX_PER_OUTER`: inner flows one outer flow may hold.
    pub inner_max_per_outer: usize,
    /// `BLASTIT_FQ_INNER_MAX`: inner flows per worker.
    pub inner_max: usize,
    /// `BLASTIT_FQ_QUANTUM`: the surplus a flow gains at each of its turns.
    pub quantum: Duration,
    /// `BLASTIT_FQ_MAX_DEBT`: how far below zero one flow's surplus may go.
    pub max_debt: Duration,
    /// `BLASTIT_FQ_DEBT_TTL`: how long an idle flow with debt is kept.
    pub debt_ttl: Duration,
    /// `BLASTIT_FQ_INNER_HEADERS`: headers hashed into the inner flow key.
    pub inner_headers: Vec<String>,
    /// `BLASTIT_FQ_INNER_COOKIES`: cookies hashed into the inner flow key.
    pub inner_cookies: Vec<String>,
    /// `BLASTIT_FQ_INNER_INCLUDE_IP`: whether the full client address is part
    /// of the inner flow key.
    pub inner_include_ip: bool,
    /// `BLASTIT_CLIENT_IP_HEADER` / `BLASTIT_TRUSTED_PROXIES`: how the client
    /// address is resolved, exactly as the front end resolves `REMOTE_ADDR`
    /// (D5).
    pub client_ip: ClientIpConfig,
}

impl Default for FairConfig {
    fn default() -> Self {
        Self {
            outer_prefix_v4: FQ_OUTER_PREFIX_V4_DEFAULT,
            outer_prefix_v6: FQ_OUTER_PREFIX_V6_DEFAULT,
            outer_max: FQ_OUTER_MAX_DEFAULT,
            inner_max_per_outer: FQ_INNER_MAX_PER_OUTER_DEFAULT,
            inner_max: FQ_INNER_MAX_DEFAULT,
            quantum: FQ_QUANTUM_DEFAULT,
            max_debt: FQ_MAX_DEBT_DEFAULT,
            debt_ttl: FQ_DEBT_TTL_DEFAULT,
            inner_headers: FQ_INNER_HEADERS_DEFAULT
                .iter()
                .map(|name| (*name).to_string())
                .collect(),
            inner_cookies: FQ_INNER_COOKIES_DEFAULT
                .iter()
                .map(|name| (*name).to_string())
                .collect(),
            inner_include_ip: true,
            client_ip: ClientIpConfig::default(),
        }
    }
}

/// How often the memory high watermark is checked (§8 Sizing).
pub const MEMORY_CHECK_INTERVAL: Duration = Duration::from_secs(2);

/// §8 Sizing's memory reserve: what is kept free for the kernel, the platform's
/// agents and the next view process, `max(64 MiB, 10 % of total)`.
pub const MIN_MEM_RESERVE: u64 = 64 * 1024 * 1024;

/// Reads the machine's current memory usage, in bytes (§8 Sizing).
///
/// §9.2 #10: only aggregates are reliable — `VmRSS` does not move under gVisor
/// — so init wires this to the cgroup's own accounting (or, without cgroups,
/// `/proc/meminfo`). [`MemoryProbe::read`] returning `None` means "could not be
/// read", and every caller then does nothing rather than acting on a number it
/// does not have.
#[derive(Clone)]
pub struct MemoryProbe {
    read: Arc<dyn Fn() -> Option<u64> + Send + Sync>,
}

impl MemoryProbe {
    /// A probe around `read`.
    pub fn new(read: impl Fn() -> Option<u64> + Send + Sync + 'static) -> Self {
        Self {
            read: Arc::new(read),
        }
    }

    /// The current usage in bytes, or `None` when it cannot be read.
    pub fn read(&self) -> Option<u64> {
        (self.read)()
    }
}

impl fmt::Debug for MemoryProbe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The closure is not printable; `Clone` and `read` are its whole API.
        f.write_str("MemoryProbe")
    }
}

/// §8 Sizing's reserve for a machine of `total` bytes.
pub fn mem_reserve(total: u64) -> u64 {
    (total / 10).max(MIN_MEM_RESERVE)
}

/// §8 Sizing's derived default for `BLASTIT_MAX_VIEW_PROCESSES`.
///
/// `max(1, (total − used − reserve) / estimate)`: one view process always, so
/// a tiny instance is still usable, and `used` is clamped so a reading that
/// exceeds `total` cannot underflow. Stage 1 reports the same arithmetic in the
/// `boot` event, which is why it is a public function.
pub fn derived_view_cap(total: u64, used: u64, estimate: u64) -> u32 {
    let free = total
        .saturating_sub(used)
        .saturating_sub(mem_reserve(total));
    let width = free / estimate.max(1);
    u32::try_from(width).unwrap_or(u32::MAX).max(1)
}

impl FairConfig {
    /// `BLASTIT_FQ_QUANTUM`, in nanoseconds, never below [`FQ_QUANTUM_FLOOR`]:
    /// a quantum of zero would leave a debtor in debt for ever.
    pub(crate) fn quantum_ns(&self) -> i64 {
        let floor = self.quantum.max(FQ_QUANTUM_FLOOR);
        i64::try_from(nanos(floor)).unwrap_or(i64::MAX)
    }

    /// `BLASTIT_FQ_MAX_DEBT`, in nanoseconds: the most negative a surplus may be.
    pub(crate) fn max_debt_ns(&self) -> i64 {
        i64::try_from(nanos(self.max_debt)).unwrap_or(i64::MAX)
    }
}

/// Nanoseconds in a duration, saturating.
pub(crate) fn nanos(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
}

/// Whether a route's first view may take as long as its app needs to start
/// (`blastit dev`), or is bounded like every other wait (production).
///
/// A queued request for a route with no ready view is waiting on a view that
/// is still starting: its `SPAWN` was answered or is in flight, and its `READY`
/// has not come. Production bounds that wait by the larger of
/// [`SchedulerConfig::queue_timeout`] and [`SchedulerConfig::request_timeout`].
/// `blastit dev` does not, because there the start-up can be a compile that
/// takes minutes, and refusing it `503` would refuse a correct answer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FirstViewBound {
    /// The larger of the queue and request timeouts, as production always has it.
    #[default]
    Bounded,
    /// No bound: the request waits for the view's `READY` however long it takes.
    Unbounded,
}

/// Everything the scheduler needs to know about its budgets and timers.
#[derive(Debug, Clone)]
pub struct SchedulerConfig {
    /// `BLASTIT_MAX_WORKERS`: live request threads across every view process.
    pub max_workers: u32,
    /// `BLASTIT_VIEW_MAX_WORKERS`: per-view thread cap. `None` means
    /// `BLASTIT_MAX_WORKERS`.
    pub view_max_workers: Option<u32>,
    /// `BLASTIT_QUEUE_SIZE`: requests that may wait for a worker slot.
    pub queue_size: usize,
    /// `BLASTIT_QUEUE_TIMEOUT`: how long one of them may wait for a worker. A
    /// route's first view still starting is bounded by the larger of this and
    /// `BLASTIT_REQUEST_TIMEOUT`, unless `first_view_bound` is
    /// [`FirstViewBound::Unbounded`] (`blastit dev`).
    pub queue_timeout: Duration,
    /// Whether a route's first view may take as long as its app needs to start
    /// (see [`FirstViewBound`]). `Bounded` unless a `blastit dev` boot asks for
    /// `Unbounded`.
    pub first_view_bound: FirstViewBound,
    /// How long a queued request for a busy route may wait, in place of
    /// [`SchedulerConfig::queue_timeout`]. A route is busy when it has a ready view and
    /// no ready view admits a request now (each is at its worker cap, or refusing work);
    /// a request that waits only for the global budget behind an idle view keeps
    /// `queue_timeout`. Only [`FirstViewBound::Unbounded`] (`blastit dev`) honours this:
    /// a `blastit dev` boot with a Node view sets it to the load limit
    /// (`node_view::dev_patience`), so a queued request waits for a busy view as its
    /// dispatched request does. `None` keeps `queue_timeout`, as production always has.
    pub busy_queue_limit: Option<Duration>,
    /// `blastit dev --learn`: serve an unrouted request with the app instead of
    /// answering `404`, one at a time, so its SQL can be attributed to
    /// `ObsTarget::Unrouted` (`R26`, design §4.2 D.2).
    ///
    /// A `json`/`form` body on a *routed* request is still validated exactly as
    /// in production: learn mode only relaxes the unrouted fallback.
    pub learn_mode: bool,
    /// `BLASTIT_MAX_BODY_BYTES`: the largest `json`/`form` body the scheduler
    /// buffers before transcoding it (`R14`, `R15`).
    ///
    /// `blastit-http` enforces the same ceiling on the wire; this is the
    /// scheduler's own fail-closed check for a body that arrived in frames
    /// anyway.
    pub max_body_bytes: u64,
    /// `BLASTIT_FAIR_QUEUING=on`: order the admission queue by the two-level
    /// fair scheduler instead of first-in-first-out (D5).
    ///
    /// `off` (the default) is exactly the §2.4 FIFO.
    pub fair_queuing: bool,
    /// The `BLASTIT_FQ_*` knobs of that scheduler (D5).
    pub fair: FairConfig,
    /// `BLASTIT_REQUEST_TIMEOUT`: time until the client gets a `504`. It also
    /// feeds the wait of a queued request while its route's first view starts:
    /// the larger of this and `BLASTIT_QUEUE_TIMEOUT`, unless `first_view_bound`
    /// is [`FirstViewBound::Unbounded`].
    pub request_timeout: Duration,
    /// The wall clock of a request dispatched to a view, from dispatch to its
    /// answer: past it the request gets a `504` (`expire_requests`). `None` is
    /// `request_timeout`, which production uses. `Some` is a dispatched request's
    /// own limit, read only at view dispatch; static reads, spawns, drains and
    /// leaving views always keep `request_timeout`. A `blastit dev` boot with a
    /// Node view sets it to the probe limit, for every route of that boot.
    pub dispatch_timeout: Option<Duration>,
    /// `BLASTIT_STUCK_THREADS`: overdue threads before a view is recycled.
    pub stuck_threads: u32,
    /// `BLASTIT_VIEW_SPAWN=eager`: spawn every view at startup.
    pub eager_spawn: bool,
    /// `BLASTIT_VIEW_IDLE_TIMEOUT`: retire an idle view after this long. Zero
    /// disables idle retirement.
    pub idle_timeout: Duration,
    /// `BLASTIT_VIEW_MAX_REQUESTS`: retire a view after this many dispatches.
    /// Zero disables the cap.
    pub max_requests: u64,
    /// `BLASTIT_MAX_VIEW_PROCESSES`: live view process cap, enforced by
    /// retiring the least-recently-used idle view. `None` means the §8 default
    /// derived from memory (see [`derived_view_cap`]), which the scheduler
    /// takes before its startup burst and again once init reports a preloaded
    /// view process (§4).
    pub max_view_processes: Option<u32>,
    /// `BLASTIT_HEALTH_PATH`: answered by the scheduler itself.
    pub health_path: String,
    /// `BLASTIT_SCRIPT_NAME`: mount prefix stripped before routing.
    pub script_name: Option<String>,
    /// `BLASTIT_FRAME_MAX`: the frame limit of every channel the scheduler
    /// speaks on.
    pub frame_limits: Limits,
    /// How long to wait before respawning a route whose last spawn failed.
    pub spawn_backoff: Duration,
    /// Reads the machine's current memory usage (§8 Sizing).
    pub memory_usage: Option<MemoryProbe>,
    /// `BLASTIT_MEM_HIGH_WATERMARK`: retire one idle view above this usage, in
    /// bytes. `None` disables the check.
    pub mem_high_watermark_bytes: Option<u64>,
    /// How often the watermark is checked (`MEMORY_CHECK_INTERVAL`).
    pub memory_check_interval: Duration,
    /// The memory the derived cap is measured against, in bytes: `min(MemTotal,
    /// cgroup limit)` (§8 Sizing). `None` leaves the cap unset.
    pub mem_total_bytes: Option<u64>,
    /// `BLASTIT_VIEW_MEM_ESTIMATE`, in bytes: what one more view process is
    /// expected to cost.
    pub view_mem_estimate: u64,
    /// The manifest's directory, absolute: static roots are declared relative
    /// to it (design §4.7).
    ///
    /// Stage 1 sets it once, from the manifest path it discovered; the
    /// scheduler never re-derives it. Empty means "not set", which only
    /// matters to a manifest that declares a `static` mount.
    pub manifest_dir: PathBuf,
    /// The largest static file served, in bytes: `STATIC_MAX_FILE_BYTES`, with
    /// no environment variable and no manifest key (design §4.6).
    pub static_max_bytes: u64,
    /// The file's top-level `static "<prefix>"` mounts, in file order (§9.1).
    ///
    /// A mount is not a route: it owns no uid and starts no process, so the
    /// scheduler receives it beside the route table. Every root is opened from
    /// [`SchedulerConfig::manifest_dir`] before the first request, and a request
    /// path is matched against the mounts before any view (§9.2).
    pub mounts: Vec<StaticMount>,
    /// Whether this is production `blastit`. A production view whose unowned CPU
    /// stays past `BLASTIT_FQ_MAX_DEBT` is recycled; `blastit dev` only warns
    /// (ADR-0018 point 7). Off by default, so nothing is recycled unless asked.
    pub production: bool,
}

impl Default for SchedulerConfig {
    fn default() -> Self {
        Self {
            max_workers: 16,
            view_max_workers: None,
            queue_size: 256,
            queue_timeout: Duration::from_secs(10),
            first_view_bound: FirstViewBound::Bounded,
            busy_queue_limit: None,
            learn_mode: false,
            max_body_bytes: 100 * 1024 * 1024,
            fair_queuing: false,
            fair: FairConfig::default(),
            request_timeout: Duration::from_secs(30),
            dispatch_timeout: None,
            stuck_threads: 4,
            eager_spawn: false,
            idle_timeout: Duration::from_secs(600),
            max_requests: 0,
            max_view_processes: None,
            health_path: "/_blastit/health".to_string(),
            script_name: None,
            frame_limits: Limits::default(),
            spawn_backoff: SPAWN_BACKOFF,
            memory_usage: None,
            mem_high_watermark_bytes: None,
            memory_check_interval: MEMORY_CHECK_INTERVAL,
            mem_total_bytes: None,
            view_mem_estimate: 32 * 1024 * 1024,
            manifest_dir: PathBuf::new(),
            // The one source of the ceiling is the responder's constant
            // (`STATIC_MAX_FILE_BYTES`, no environment variable, no manifest
            // key, design §4.6). A build that compiled no responder serves no
            // file — `run` refuses a manifest with a mount — so the field keeps
            // its shape and no number.
            #[cfg(feature = "static")]
            static_max_bytes: crate::static_asset::STATIC_MAX_FILE_BYTES,
            #[cfg(not(feature = "static"))]
            static_max_bytes: 0,
            mounts: Vec::new(),
            production: false,
        }
    }
}

impl SchedulerConfig {
    /// The per-view thread cap: `BLASTIT_VIEW_MAX_WORKERS`, or the global
    /// budget when that is unset (§8.2).
    pub fn view_worker_cap(&self) -> u32 {
        self.view_max_workers.unwrap_or(self.max_workers)
    }

    /// Whether the memory high watermark can be watched at all: §8 Sizing needs
    /// both a usage to read and a watermark to compare it against.
    pub fn watches_memory(&self) -> bool {
        self.memory_usage.is_some() && self.mem_high_watermark_bytes.is_some()
    }
}
