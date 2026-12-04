//! What a boot hands the supervisor once every fork is made: the configuration,
//! the routes, the component table, and the dev-only channels a reload cycle needs.

use std::collections::BTreeMap;
use std::os::fd::{OwnedFd, RawFd};

use blastit_events::Component;
use blastit_frame::Limits;
use blastit_sys::{SignalFd, SignalMask};

use crate::config::Config;
use crate::mem_usage;
use crate::stage1::ViewChildPlans;
use crate::supervise::ComponentPipes;

/// Everything stage 1 needs once an interpreter is available (§4).
pub(in crate::stage1) struct Serving {
    /// The configuration, already parsed.
    pub(in crate::stage1) config: Config,
    /// Frame limits of every channel.
    pub(in crate::stage1) limits: Limits,
    /// One entry per view slot, in scheduler routing order.
    pub(in crate::stage1) routes: Vec<blastit_scheduler::RouteInfo>,
    /// One entry per view slot: the embedded-PHP worker it forks, or `None`
    /// for a WSGI view (`ADR-0010` §1). Built and verified at boot.
    #[cfg(feature = "php")]
    pub(in crate::stage1) php: Vec<Option<blastit_view_php::PhpBinding>>,
    /// Number of views declared in the `Blastfile` (reported on `ready`).
    pub(in crate::stage1) declared_routes: usize,
    /// Whether each route may keep `AF_INET`/`AF_INET6`, by route index (§7.3).
    /// Only a build that forks a view reads it.
    #[cfg_attr(not(feature = "python"), allow(dead_code))]
    pub(in crate::stage1) egress: Vec<bool>,
    /// The identity and filter each route's view child keeps
    /// (`view-crates-architecture` §4.4 D1), decided above where the boot mode
    /// exists; a build without the `python` feature still lays them out, and
    /// only the WSGI fork reads them (`fork_for` and the fork it feeds).
    pub(in crate::stage1) plans: ViewChildPlans,
    /// The memory reading taken before the fork, for §8 Sizing. Reported by the
    /// preload event, which only a build with an interpreter emits.
    #[cfg_attr(not(feature = "python"), allow(dead_code))]
    pub(in crate::stage1) memory: Option<mem_usage::Usage>,
    /// init's end of `ctl.chan`.
    pub(in crate::stage1) ctl: OwnedFd,
    /// The signalfd init listens on.
    pub(in crate::stage1) signals: SignalFd,
    /// The mask to put back in every child.
    pub(in crate::stage1) mask: SignalMask,
    /// The components to supervise, by pid.
    pub(in crate::stage1) components: BTreeMap<i32, (Component, ComponentPipes)>,
    /// The `(libpython, shim)` descriptors this image adopted and verified
    /// (design §1.2.1 item 6). Held until the supervisor either takes them for
    /// a reload or the boot ends.
    pub(in crate::stage1) py_fds: Option<(std::os::fd::OwnedFd, std::os::fd::OwnedFd)>,
    /// The `blastit dev` runtime root, when this is a dev boot (`R20`).
    pub(in crate::stage1) dev: Option<crate::dev_learn::Dev>,
    /// The `dev --learn` observation and attribution channels (`R29`).
    pub(in crate::stage1) learn: Option<crate::dev_learn::Learn>,
    /// Whether this `dev` boot wants live reload (`--dev-reload=on`, the
    /// default). `false` under `--no-reload`: no watcher, no marks, no report
    /// socket, no audit hook (§4.1, `R1`). Only a build with an interpreter
    /// builds one.
    #[cfg_attr(not(feature = "python"), allow(dead_code))]
    pub(in crate::stage1) dev_reload: bool,
    /// The scheduler's end of `http.chan`, kept for a dev boot with reload on
    /// (and for a replacement image that adopted it) so the cycle can hand it
    /// to the new scheduler without `http` losing its peer (§4.6 step 5).
    #[cfg_attr(not(feature = "python"), allow(dead_code))]
    pub(in crate::stage1) chan: Option<OwnedFd>,
    /// This image's end of the dev-only dbproxy policy socket.
    #[cfg_attr(not(feature = "python"), allow(dead_code))]
    pub(in crate::stage1) policy: Option<OwnedFd>,
    /// The `--learn` descriptor numbers, for the next adoption document.
    #[cfg_attr(not(feature = "python"), allow(dead_code))]
    pub(in crate::stage1) learn_fds: Option<(RawFd, Option<RawFd>)>,
    /// What a reload cycle re-execs with; `None` on every boot that cannot
    /// cycle.
    #[cfg_attr(not(feature = "python"), allow(dead_code))]
    pub(in crate::stage1) reload_source: Option<crate::supervise::ReloadSource>,
    /// Whether this image is the first half of a run (`true`) or the replacement
    /// half of a reload (`false`, which repeats neither the boot line nor
    /// `ready`).
    #[cfg_attr(not(feature = "python"), allow(dead_code))]
    pub(in crate::stage1) announce: bool,
    /// The instant the cycle that started this image began, for the one-shot
    /// post-boot `Policy::reconcile` (§4.6 step 7).
    #[cfg_attr(not(feature = "python"), allow(dead_code))]
    pub(in crate::stage1) reload_since: Option<std::time::SystemTime>,
    /// The debug-only reload fault seam stage 0 carried across the `execve`
    /// (`BLASTIT_TEST_RELOAD_FAULT`, compiled out of release builds).
    #[cfg_attr(not(feature = "python"), allow(dead_code))]
    pub(in crate::stage1) reload_fault: Option<String>,
    /// The `(route, proxy)` pairs this image's manifest declares, which are the
    /// pairs dbproxy's listeners were bound for (§4.8).
    #[cfg_attr(not(feature = "python"), allow(dead_code))]
    pub(in crate::stage1) boot_pairs: std::collections::BTreeSet<(String, String)>,
}
