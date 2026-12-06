//! A Node view's boot and fork: the composition root's half of `ADR-0018`
//! points 1 to 5.
//!
//! `blastit-view-node` owns the mechanics: the four pins, the bootstrap it writes,
//! and the child sequence that execs the pinned `node`. This module decides what
//! they are given. Stage 1 calls [`bind`] once per boot, before anything listens,
//! and the supervisor calls [`NodeBoot::fork_slot`] for each `SPAWN` of a Node
//! slot. The scheduler and dispatch see only `view.chan`, as for a WSGI or PHP view.

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use blastit_frame::Limits;
use blastit_manifest::Manifest;
use blastit_scheduler::RouteInfo;
use blastit_sys::SignalMask;
use blastit_view::spawn::{ForkProtocol, Forker, SpawnContext};
use blastit_view_node::{BootIdentity, ForkedNodeView, NodeMode, NodeRuntime, NodeViewSpawn};

use crate::child::Privileges;
use crate::config::Config;
use crate::dev_learn::Dev;
use crate::py::PyForkHooks;
use crate::stage1::ViewChildPlans;
use crate::supervise::{Forked, view_home, view_nproc};

/// The descriptor budget a Node view has: the same one a WSGI view gets
/// (`py_view::VIEW_NOFILE`), so the two runtimes are bounded alike.
pub(crate) const VIEW_NOFILE: u64 = 1024;

/// Where production keeps each boot's bootstrap: beside the per-view directories
/// (`config::view_dir`), root-owned and out of every view's reach.
const PRODUCTION_SCRATCH: &str = "/run/blastit/node";

/// The Node half of one boot: the pinned objects every Node view is forked from,
/// the first slot a Node view serves, and the environment the views start with.
pub struct NodeBoot {
    runtime: NodeRuntime,
    first_slot: usize,
    env: Vec<(String, String)>,
    /// The project root: the directory every Node view starts in (`ADR-0018` F1,
    /// SvelteKit resolves its configuration from the working directory).
    project: PathBuf,
    /// Whether this boot's views run Vite (`ADR-0018` point 6): only `dev`, and
    /// only on a project with Vite.
    mode: NodeMode,
}

/// What one Node slot's fork is made from: the route, and the per-spawn decisions
/// the supervisor has already made, as values.
pub(crate) struct NodeSlot<'a> {
    /// The view slot being forked.
    pub(crate) index: usize,
    /// The route's name and uid.
    pub(crate) info: &'a RouteInfo,
    /// The identity and filter stage 1 decided for every slot.
    pub(crate) plans: &'a ViewChildPlans,
    /// Whether the route's view may reach the network.
    pub(crate) egress: bool,
    /// The view's private directory: `HOME` and `TMPDIR`.
    pub(crate) dir: &'a Path,
    /// `RLIMIT_NPROC` for the view's uid, or `None` where it is not set (`dev`).
    pub(crate) nproc: Option<u64>,
    /// The frame limits every channel uses.
    pub(crate) limits: Limits,
    /// The signal mask a forked view restores.
    pub(crate) mask: SignalMask,
    /// CPython's fork hooks when an interpreter is live in this image.
    pub(crate) hooks: Option<PyForkHooks<'a>>,
    /// The dev-only loaded-file report end, when this boot reloads (`ADR-0014`).
    pub(crate) report: Option<blastit_view::LoadedReport>,
}

/// What stage 1 holds when it probes the entry, before the supervisor exists.
pub(crate) struct BootProbe<'a> {
    pub(crate) config: &'a Config,
    pub(crate) routes: &'a [RouteInfo],
    pub(crate) egress: &'a [bool],
    pub(crate) plans: &'a ViewChildPlans,
    pub(crate) limits: Limits,
    pub(crate) dev: Option<&'a Dev>,
    /// The probe's CPU budget (`BLASTIT_PROBE_TIMEOUT_MS`).
    pub(crate) cpu: Duration,
    /// The probe's wall limit, where the configuration sets one.
    pub(crate) wall: Option<Duration>,
}

impl NodeBoot {
    /// Whether view slot `slot` is a Node view. `entrypoint node` names the whole
    /// file, so every route from `first_slot` on is one (`--learn`'s fallback slot,
    /// when present, sits below it).
    pub fn serves(&self, slot: usize) -> bool {
        slot >= self.first_slot
    }

    /// Forks the Node view for `slot`, under the identity and filter its slot was
    /// decided with. The child starts in the project root (`ADR-0018` F1) and sees
    /// the view's private directory as `HOME` and `TMPDIR`.
    ///
    /// # Errors
    ///
    /// A slot with no decided identity, or whatever the fork refuses with.
    pub(crate) fn fork_slot(&self, slot: NodeSlot<'_>) -> io::Result<Forked> {
        self.fork_view(slot).map(Forked::from)
    }

    /// Forks one Node view and returns it as the Node crate has it, for the
    /// supervisor's `SPAWN` and for the boot probe alike.
    fn fork_view(&self, slot: NodeSlot<'_>) -> io::Result<ForkedNodeView> {
        let NodeSlot {
            index,
            info,
            plans,
            egress,
            dir,
            nproc,
            limits,
            mask,
            hooks,
            report,
        } = slot;
        let (Some(privileges), Some(filter)) = (
            plans.privileges.get(index).copied(),
            plans.filter.get(index).copied(),
        ) else {
            return Err(io::Error::other(format!(
                "route {:?} (slot {index}): this boot has no view child plan for the slot, so \
                 no identity or filter was decided for it",
                info.name
            )));
        };
        let ctx = SpawnContext {
            route: info.name.clone(),
            uid: info.uid,
            frame_limits: limits,
            rlimits: blastit_sys::Rlimits {
                nproc,
                nofile: Some(VIEW_NOFILE),
                core_zero: true,
            },
            privileges,
            filter,
            egress,
            mask,
        };
        // The protocol is the image's: CPython's three hooks run only when an
        // interpreter is live here, and the forker refuses a mismatch.
        let protocol = if hooks.is_some() {
            ForkProtocol::InterpreterLive
        } else {
            ForkProtocol::NoInterpreter
        };
        let forker = |protocol| crate::forking::fork_for(protocol, hooks);
        self.fork(ctx, dir, protocol, &forker, report)
    }

    /// The boot probe's refusal sentence: the entry's path and why it did not boot.
    fn refusal(&self, reason: &dyn std::fmt::Display) -> String {
        format!("Node entry {:?}: {reason}", self.runtime.entry_path())
    }

    /// [`NodeBoot::probe`] for the boot's first Node slot, built from what stage 1
    /// holds when it calls this: no supervisor exists yet, so the slot's identity,
    /// filter and limits are the ones every later `SPAWN` of that slot gets.
    ///
    /// # Errors
    ///
    /// The refusal sentence, naming the entry.
    pub(crate) fn probe_boot(&self, boot: BootProbe<'_>) -> Result<(), String> {
        let BootProbe {
            config,
            routes,
            egress,
            plans,
            limits,
            dev,
            cpu,
            wall,
        } = boot;
        let index = self.first_slot;
        let refuse = |reason: &dyn std::fmt::Display| self.refusal(reason);
        let info = routes
            .get(index)
            .ok_or_else(|| refuse(&"this boot has no view slot for it"))?;
        let mask = blastit_sys::current_signal_mask().map_err(|err| refuse(&err))?;
        let (dir, drop_privileges) = view_home(dev, index, info.uid);
        let slot = NodeSlot {
            index,
            info,
            plans,
            egress: egress.get(index).copied().unwrap_or(false),
            dir: &dir,
            nproc: view_nproc(config.view_worker_cap(), drop_privileges),
            limits,
            mask,
            hooks: None,
            report: None,
        };
        self.probe(slot, probe_budget(cpu, wall))
    }

    /// Proves the entry boots before anything listens (`ADR-0018` point 5): forks
    /// one view under the first Node slot's identity and filter, waits for its
    /// `READY`, and ends it. A module that exports neither `handler` nor `default`
    /// never reports it, so the boot refuses with the bootstrap's sentence instead
    /// of the first request answering `502`.
    ///
    /// A Vite `dev` boot loads the entry on its first request and has nothing to
    /// prove here. The entry's top-level code runs once more for the probe.
    ///
    /// # Errors
    ///
    /// The refusal sentence, naming the entry.
    pub(crate) fn probe(&self, slot: NodeSlot<'_>, within: Duration) -> Result<(), String> {
        if self.mode == NodeMode::Vite {
            return Ok(());
        }
        let refuse = |reason: &dyn std::fmt::Display| self.refusal(reason);
        let slot_route = slot.info.name.clone();
        let forked = self.fork_view(slot).map_err(|err| refuse(&err))?;
        blastit_view_node::await_ready(forked, &slot_route, within)
            .map_err(|reason| refuse(&reason))
    }

    /// Re-records the entry for a dev reload that restarts the views (see
    /// [`NodeRuntime::repin_entry`]).
    pub(crate) fn repin_entry(&mut self) -> Result<(), String> {
        self.runtime.repin_entry().map_err(|err| err.to_string())
    }

    fn fork(
        &self,
        ctx: SpawnContext,
        dir: &Path,
        protocol: ForkProtocol,
        forker: Forker<'_>,
        report: Option<blastit_view::LoadedReport>,
    ) -> io::Result<ForkedNodeView> {
        // HOME and TMPDIR name the view's private directory, through the one helper
        // every view crate uses (`blastit_sys::view_env`), so no view can name another.
        let scratch = blastit_sys::view_env::scratch_vars(dir)?;
        let mut env = self.env.clone();
        env.retain(|(key, _)| !blastit_sys::view_env::SCRATCH_VARS.contains(&key.as_str()));
        env.extend(
            scratch
                .into_iter()
                .map(|(name, value)| (name.to_owned(), value)),
        );
        blastit_view_node::fork_node_view(
            NodeViewSpawn {
                ctx,
                runtime: &self.runtime,
                working_dir: self.project.clone(),
                env,
                protocol,
                mode: self.mode,
                report,
            },
            forker,
        )
    }
}

/// Pins the Node objects for this boot (`ADR-0018` §4). `Ok(None)` when the file
/// declares no Node view.
///
/// `slots` is the number of view slots the boot routes to. The privileges are the
/// first Node slot's: the pins refuse a file the view uid owns, and the project
/// tree is one owner. The environment is the one stage 0 prepared and handed over
/// in the document (`Config::app_env`), never read from this process.
///
/// # Errors
///
/// One sentence, naming the entry, when the handoff is missing, a path is not
/// usable, or a pin refuses.
pub fn bind(
    config: &Config,
    manifest: &Manifest,
    slots: usize,
    plans: &ViewChildPlans,
    dev: Option<&Dev>,
) -> Result<Option<NodeBoot>, String> {
    let Some(node) = manifest.node() else {
        return Ok(None);
    };
    let refuse = |err: &dyn std::fmt::Display| format!("entrypoint node {:?}: {err}", node.entry);
    let handoff = config
        .node_handoff
        .as_ref()
        .ok_or_else(|| refuse(&"stage 0 resolved no node binary or shim for this boot"))?;
    let first_slot = slots.saturating_sub(manifest.routes().len());
    let privileges: Privileges = plans
        .privileges
        .get(first_slot)
        .copied()
        .ok_or_else(|| refuse(&"this boot has no view child plan for it"))?;
    let project = absolute(&config.manifest_dir).map_err(|err| refuse(&err))?;
    let entry = absolute(&project.join(&node.entry)).map_err(|err| refuse(&err))?;
    let binary = absolute(&handoff.binary).map_err(|err| refuse(&err))?;
    let shim = absolute(&handoff.shim).map_err(|err| refuse(&err))?;
    let scratch = scratch_dir(dev).map_err(|err| refuse(&format!("scratch directory: {err}")))?;
    // `ADR-0018` point 6: Vite runs only under `dev`, and only where the project
    // installs it. A production or `check` boot is `Serve` by construction.
    let mode = if dev.is_some() && vite_project(&project) {
        NodeMode::Vite
    } else {
        NodeMode::Serve
    };
    // The boot's own uid, read at this composition point (the same euid stage 0 saw:
    // `execve` keeps it), and passed in: the Node view never asks the process for it.
    let identity = BootIdentity {
        privileges,
        init_uid: crate::stage0::current_uid(),
    };
    let runtime = NodeRuntime::prepare_in_mode(&scratch, &binary, &shim, &entry, identity, mode)
        .map_err(|err| refuse(&err))?;
    Ok(Some(NodeBoot {
        runtime,
        first_slot,
        env: config
            .app_env
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
        project,
        mode,
    }))
}

/// The boot probe's budget for the view's `READY`: the configured wall limit, else
/// six CPU budgets with a 30 s floor (the php probe's own budget, `stage1::adopt`).
fn probe_budget(cpu: Duration, wall: Option<Duration>) -> Duration {
    wall.unwrap_or_else(|| (cpu * 6).max(Duration::from_secs(30)))
}

/// Whether the project has Vite installed beside its `Blastfile` and a
/// `vite.config.*` (`ADR-0018` point 6). The version is the bootstrap's to check
/// (it names the version it found), so this asks only for the files.
fn vite_project(project: &Path) -> bool {
    const CONFIGS: [&str; 6] = ["js", "mjs", "cjs", "ts", "mts", "cts"];
    project.join("node_modules/vite/package.json").is_file()
        && CONFIGS
            .iter()
            .any(|ext| project.join(format!("vite.config.{ext}")).is_file())
}

impl From<ForkedNodeView> for Forked {
    fn from(view: ForkedNodeView) -> Self {
        Self {
            pid: view.pid,
            scheduler_end: view.scheduler_end,
            stdout: view.stdout,
            stderr: view.stderr,
            fork_ms: view.fork_ms,
        }
    }
}

/// The directory one boot's bootstrap is written into. Each boot gets its own
/// fresh name, so a replaced bootstrap cannot be mistaken for this boot's.
#[expect(
    clippy::disallowed_methods,
    reason = "the per-boot Node scratch is named fresh each boot and keeps its current mode; a named mode is a follow-up (ADR-0019)"
)]
fn scratch_dir(dev: Option<&Dev>) -> io::Result<PathBuf> {
    let base = match dev {
        // `<dev root>/views/<index>`: two levels up is the dev root, which is the
        // only place a `blastit dev` boot may write.
        Some(dev) => dev
            .view_dir(0)
            .parent()
            .and_then(Path::parent)
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
            .join("node"),
        None => PathBuf::from(PRODUCTION_SCRATCH),
    };
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let dir = base.join(format!("{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn absolute(path: &Path) -> io::Result<PathBuf> {
    std::path::absolute(path)
}
