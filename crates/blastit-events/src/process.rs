//! View process records: forked, exited, retired on purpose, and the live cap
//! on how many view processes there may be.

/// Why a view process was retired.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum RetireReason {
    /// `BLASTIT_VIEW_IDLE_TIMEOUT` expired.
    Idle,
    /// `BLASTIT_VIEW_MAX_REQUESTS` was reached.
    MaxRequests,
    /// Too many threads exceeded `BLASTIT_REQUEST_TIMEOUT`.
    StuckThreads,
    /// The memory high-watermark was crossed.
    MemoryPressure,
    /// The least-recently-used view under `BLASTIT_MAX_VIEW_PROCESSES`.
    LruCap,
    /// `blastit dev` reloaded every view together after a tracked file changed
    /// (`ADR-0014` decision 3).
    Reload,
    /// Anything else.
    Other(String),
}

impl RetireReason {
    /// The reason a JSON name stands for. A name outside the set is kept as
    /// [`RetireReason::Other`], so an unknown reason still decodes.
    pub fn parse(name: &str) -> Self {
        match name {
            "idle" => Self::Idle,
            "max_requests" => Self::MaxRequests,
            "stuck_threads" => Self::StuckThreads,
            "memory_pressure" => Self::MemoryPressure,
            "lru_cap" => Self::LruCap,
            "reload" => Self::Reload,
            other => Self::Other(other.to_string()),
        }
    }

    /// The name used in the JSON stream.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Idle => "idle",
            Self::MaxRequests => "max_requests",
            Self::StuckThreads => "stuck_threads",
            Self::MemoryPressure => "memory_pressure",
            Self::LruCap => "lru_cap",
            Self::Reload => "reload",
            Self::Other(reason) => reason,
        }
    }
}

/// How a view process ended.
///
/// A wait status is either an exit code or a signal, never both, so the model
/// has one enum instead of two options. `process.exited` writes one of the
/// `status` and `signal` fields from it, or neither when init's own `SIGKILL`
/// ended a view it retired (then [`ProcessExited::exit`] is `None`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ExitKind {
    /// The process exited by itself with this code.
    Status(i32),
    /// The process was killed by this signal.
    Signal(i32),
}

impl ExitKind {
    /// The exit code or the signal number.
    pub const fn code(self) -> i32 {
        match self {
            Self::Status(code) | Self::Signal(code) => code,
        }
    }

    /// Whether the ending counts as a crash, so `process.exited` is a warning:
    /// it was signalled, or it exited non-zero.
    pub const fn is_crash(self) -> bool {
        match self {
            Self::Signal(_) => true,
            Self::Status(0) => false,
            Self::Status(_) => true,
        }
    }
}

/// A view process was forked (§8.1 `process.spawned`).
#[derive(Debug, Clone, PartialEq)]
pub struct ProcessSpawned {
    pub(crate) pid: u32,
    pub(crate) uid: u32,
    pub(crate) fork_ms: f64,
}

impl ProcessSpawned {
    /// A spawn record.
    pub fn new(pid: u32, uid: u32, fork_ms: f64) -> Self {
        Self { pid, uid, fork_ms }
    }

    /// The new process.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// The uid it runs under.
    pub fn uid(&self) -> u32 {
        self.uid
    }

    /// How long the fork took, in milliseconds.
    pub fn fork_ms(&self) -> f64 {
        self.fork_ms
    }
}

/// A view process ended (§8.1 `process.exited`).
///
/// A view init retired first (`process.retired` came before it) carries the retire
/// `reason`. The `SIGKILL` init sent it is no ending, so `exit` is `None` when that
/// kill was the only one; a view that left by itself keeps its status.
#[derive(Debug, Clone, PartialEq)]
pub struct ProcessExited {
    pub(crate) pid: u32,
    pub(crate) uid: u32,
    pub(crate) exit: Option<ExitKind>,
    pub(crate) retired: Option<RetireReason>,
}

impl ProcessExited {
    /// An exit record for `pid`, which ended with `exit`.
    pub fn new(pid: u32, uid: u32, exit: ExitKind) -> Self {
        Self {
            pid,
            uid,
            exit: Some(exit),
            retired: None,
        }
    }

    /// The exit record of a view init retired for `reason`. `exit` is how the view
    /// ended on its own, or `None` when only the `SIGKILL` init sent it ended it.
    pub fn retired(pid: u32, uid: u32, exit: Option<ExitKind>, reason: RetireReason) -> Self {
        Self {
            pid,
            uid,
            exit,
            retired: Some(reason),
        }
    }

    /// Whether the ending is a crash, so `process.exited` is a warning: the
    /// [`ExitKind::is_crash`] of its exit. No exit (init's own `SIGKILL` on a retired
    /// view) is not a crash.
    pub fn is_crash(&self) -> bool {
        self.exit.is_some_and(ExitKind::is_crash)
    }

    /// The process that ended.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// The uid it ran under.
    pub fn uid(&self) -> u32 {
        self.uid
    }

    /// How it ended on its own: an exit code or a signal. `None` when only the
    /// `SIGKILL` init sent a retired view ended it.
    pub fn exit(&self) -> Option<ExitKind> {
        self.exit
    }
}

/// A view process was retired on purpose (§8.1 `process.retired`).
#[derive(Debug, Clone, PartialEq)]
pub struct ProcessRetired {
    pub(crate) pid: u32,
    pub(crate) uid: u32,
    pub(crate) reason: RetireReason,
}

impl ProcessRetired {
    /// A retirement record.
    pub fn new(pid: u32, uid: u32, reason: RetireReason) -> Self {
        Self { pid, uid, reason }
    }

    /// The process that was retired.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// The uid it ran under.
    pub fn uid(&self) -> u32 {
        self.uid
    }

    /// Why it was retired.
    pub fn reason(&self) -> &RetireReason {
        &self.reason
    }
}

/// The live view process cap in force, and the cost per view process it was
/// derived from (§8.1 `process.cap`).
///
/// The scheduler emits one of these when its measured cost per view, or the
/// cap that follows from it, changes — never once per request. §8 Sizing's
/// derived cap is a divisor away from the configured
/// `BLASTIT_VIEW_MEM_ESTIMATE`, and this event is where the divisor an
/// operator can actually measure appears.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessCap {
    pub(crate) estimate_bytes: u64,
    pub(crate) cap: u32,
}

impl ProcessCap {
    /// A cap of `cap` view processes, from `estimate_bytes` per process.
    pub fn new(estimate_bytes: u64, cap: u32) -> Self {
        Self {
            estimate_bytes,
            cap,
        }
    }

    /// The cost of one view process the cap was derived from, in bytes.
    pub fn estimate_bytes(&self) -> u64 {
        self.estimate_bytes
    }

    /// The live view process cap in force.
    pub fn cap(&self) -> u32 {
        self.cap
    }
}

/// What the scheduler did about a view process whose unowned CPU passed the
/// cap (ADR-0018 point 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnownedAction {
    /// A production view was retired, so its route grows a new process.
    Recycled,
    /// `blastit dev`: Vite's watcher is expected to spend this CPU, so the view
    /// keeps running and the event only warns.
    Warned,
}

impl UnownedAction {
    /// The name used in the JSON stream.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Recycled => "recycled",
            Self::Warned => "warned",
        }
    }
}

/// A view process held more CPU than its flows were charged, past the
/// `BLASTIT_FQ_MAX_DEBT` cap, with no stream open for `BLASTIT_FQ_DEBT_TTL`
/// (ARCHITECTURE.md §8.1, `process.unowned`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessUnowned {
    pub(crate) pid: u32,
    pub(crate) unowned_ns: u64,
    pub(crate) cap_ns: u64,
    pub(crate) action: UnownedAction,
}

impl ProcessUnowned {
    /// A view process `pid` whose unowned CPU, `unowned_ns`, passed `cap_ns`.
    pub fn new(pid: u32, unowned_ns: u64, cap_ns: u64, action: UnownedAction) -> Self {
        Self {
            pid,
            unowned_ns,
            cap_ns,
            action,
        }
    }

    /// The view process's pid.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// The CPU its process spent that no flow was charged for, in nanoseconds.
    pub fn unowned_ns(&self) -> u64 {
        self.unowned_ns
    }

    /// The cap it passed, `BLASTIT_FQ_MAX_DEBT`, in nanoseconds.
    pub fn cap_ns(&self) -> u64 {
        self.cap_ns
    }

    /// What the scheduler did about it.
    pub fn action(&self) -> UnownedAction {
        self.action
    }
}
