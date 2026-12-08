//! A Node view's boot and fork: the composition root's half of `ADR-0018`
//! points 1 to 5.
//!
//! `blastit-view-node` owns the mechanics: the pins, the bootstrap it seals in memory,
//! and the child sequence that execs the pinned `node`. This module decides what
//! they are given. Stage 1 calls [`bind`] once per boot, before anything listens,
//! and the supervisor calls [`NodeBoot::fork_slot`] for each `SPAWN` of a Node
//! slot. The scheduler and dispatch see only `view.chan`, as for a WSGI or PHP view.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use blastit_frame::Limits;
use blastit_manifest::Manifest;
use blastit_scheduler::{RouteInfo, SchedulerConfig};
use blastit_sys::SignalMask;
use blastit_view::spawn::{ForkProtocol, Forker, SpawnContext};
use blastit_view_node::{
    BootIdentity, ForkedNodeView, NodeMode, NodeRuntime, NodeViewSpawn, ReadyRefusal, Surface,
    ViteBoot,
};

mod save_check;

use crate::child::Privileges;
use crate::config::Config;
use crate::dev_learn::Dev;
use crate::py::PyForkHooks;
use crate::stage0::{not_installed, vite_install, vite_project, vite_root};
use crate::stage1::ViewChildPlans;
use crate::supervise::{Forked, view_home, view_nproc};

/// The descriptor budget a Node view has: the same one a WSGI view gets
/// (`py_view::VIEW_NOFILE`), so the two runtimes are bounded alike.
pub(crate) const VIEW_NOFILE: u64 = 1024;

/// The load limit of a `blastit dev` boot that has a Node view: the dispatch deadline and
/// the wait for a busy view.
///
/// A Node view's first answer can be slow: Vite's dependency optimizer runs in the first
/// request that needs it, on a cold `node_modules/.vite` or a loaded host. So a dispatched
/// request may take up to the one load limit (`BLASTIT_PROBE_TIMEOUT_MS`, 120 s by
/// default), instead of `BLASTIT_REQUEST_TIMEOUT`, and never less: a shorter setting is
/// raised, not refused. A request queued behind a busy route (a ready view, none of them
/// admitting a request: `route_busy`) waits for the same limit, never less than
/// `BLASTIT_QUEUE_TIMEOUT`, rather than being refused at the queue timeout while the view
/// still works (`busy_queue_limit`). A request that waits only for the global budget keeps
/// the queue timeout. The
/// wait is bounded by that limit, not unbounded. The raise applies to every route of the
/// boot, not only the Node one. Production never calls this.
pub(crate) fn dev_patience(mut cfg: SchedulerConfig, load_limit: Duration) -> SchedulerConfig {
    cfg.dispatch_timeout = Some(cfg.request_timeout.max(load_limit));
    cfg.busy_queue_limit = Some(cfg.queue_timeout.max(load_limit));
    cfg
}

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

/// Which fork a Node slot is made for: the served view, which stays in the boot's
/// process group, or the boot probe, which leads its own so it can be ended as a
/// whole (`#516`).
#[derive(Clone, Copy)]
pub(crate) enum ForkFor {
    /// The served view.
    Served,
    /// The boot probe.
    Probe,
}

/// What stage 1 holds when it probes the entry, before the supervisor exists.
pub(crate) struct BootProbe<'a> {
    pub(crate) config: &'a Config,
    pub(crate) routes: &'a [RouteInfo],
    pub(crate) egress: &'a [bool],
    pub(crate) plans: &'a ViewChildPlans,
    pub(crate) limits: Limits,
    pub(crate) dev: Option<&'a Dev>,
    /// The boot probe's clock limit (`BLASTIT_PROBE_TIMEOUT_MS`).
    pub(crate) limit: Duration,
}

/// Why the boot probe refused the Node entry (#679): the app's own failure, which `dev` with
/// reload on serves as the error page, or the boot's machinery, which refuses the boot.
#[derive(Debug)]
pub(crate) enum ProbeRefusal {
    /// The entry did not load: its syntax, an import, its top-level code or its exports.
    App(String),
    /// The probe itself could not run: a fork, the signal mask or the probe's channel.
    Boot(String),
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
        self.fork_view(slot, ForkFor::Served).map(Forked::from)
    }

    /// Forks one Node view and returns it as the Node crate has it, for the
    /// supervisor's `SPAWN` and for the boot probe alike; `purpose` decides the
    /// process group the child leads.
    fn fork_view(&self, slot: NodeSlot<'_>, purpose: ForkFor) -> io::Result<ForkedNodeView> {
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
        self.fork(ctx, dir, protocol, &forker, report, purpose)
    }

    /// The boot probe's refusal sentence: the entry's path and why it did not boot.
    fn refusal(&self, reason: &dyn std::fmt::Display) -> String {
        match self.runtime.entry_path() {
            Some(entry) => format!("Node entry {entry:?}: {reason}"),
            None => format!("Node view: {reason}"),
        }
    }

    /// [`NodeBoot::probe`] for the boot's first Node slot, built from what stage 1
    /// holds when it calls this: no supervisor exists yet, so the slot's identity,
    /// filter and limits are the ones every later `SPAWN` of that slot gets.
    ///
    /// # Errors
    ///
    /// The refusal sentence, naming the entry.
    pub(crate) fn probe_boot(&self, boot: BootProbe<'_>) -> Result<(), ProbeRefusal> {
        let BootProbe {
            config,
            routes,
            egress,
            plans,
            limits,
            dev,
            limit,
        } = boot;
        let index = self.first_slot;
        let refuse = |reason: &dyn std::fmt::Display| ProbeRefusal::Boot(self.refusal(reason));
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
        self.probe(slot, limit)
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
    pub(crate) fn probe(&self, slot: NodeSlot<'_>, within: Duration) -> Result<(), ProbeRefusal> {
        if self.mode == NodeMode::Vite {
            return Ok(());
        }
        let slot_route = slot.info.name.clone();
        let forked = self
            .fork_view(slot, ForkFor::Probe)
            .map_err(|err| ProbeRefusal::Boot(self.refusal(&err)))?;
        // A dev syntax error gets its line from `node --check`, a fresh child forked through the same
        // forker and protocol the probe uses, bounded by this same clock limit (#645).
        blastit_view_node::probe_ready(forked, &slot_route, within).map_err(|refusal| match refusal
        {
            ReadyRefusal::Entry(reason) => {
                let forker = |protocol: ForkProtocol| crate::forking::fork_for(protocol, None);
                ProbeRefusal::App(self.refusal(&self.runtime.locate_syntax_error(
                    reason,
                    &self.project,
                    within,
                    &forker,
                    ForkProtocol::NoInterpreter,
                )))
            }
            ReadyRefusal::Probe(reason) => ProbeRefusal::Boot(self.refusal(&reason)),
        })
    }

    /// The entry file this boot pins, which the live-reload watcher must hold from the boot
    /// (#679): a first boot whose entry cannot load never reports it as loaded, so no view
    /// would have marked the file that the fixing save writes.
    pub(crate) fn entry_file(&self) -> Option<PathBuf> {
        self.runtime.entry_path().map(Path::to_path_buf)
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
        purpose: ForkFor,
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
        let spawn = NodeViewSpawn {
            ctx,
            runtime: &self.runtime,
            working_dir: self.project.clone(),
            env,
            protocol,
            mode: self.mode,
            report,
            before_exec: None,
        };
        match purpose {
            ForkFor::Served => blastit_view_node::fork_node_view(spawn, forker),
            ForkFor::Probe => blastit_view_node::fork_node_probe(spawn, forker),
        }
    }
}

/// Why [`bind`] refused the boot: the sentence, and the OS error it failed on when one did. The
/// OS error goes on the `init.refused` event as data (`#650`); it is never read back out of the
/// sentence.
#[derive(Debug)]
pub struct BindRefusal {
    /// The sentence, naming the entry or the Node view.
    pub message: String,
    /// The raw OS error (`98` for a port in use, `2` for a missing file), when one caused it.
    pub os_error: Option<i32>,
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
) -> Result<Option<NodeBoot>, BindRefusal> {
    // The file's `entrypoint node`, if it names one. A `blastit dev` Vite view with no entry
    // (`config.node_entryless`) is a Node boot too, with no entry file (`ADR-0018` point 6).
    let named = match manifest.node() {
        Some(node) => Some(node.entry.as_str()),
        None if config.node_entryless => None,
        None => return Ok(None),
    };
    let refuse = |err: &dyn std::fmt::Display| BindRefusal {
        message: match named {
            Some(entry) => format!("entrypoint node {entry:?}: {err}"),
            None => format!("node view: {err}"),
        },
        os_error: None,
    };
    // `#543`: `entrypoint vite` names its own Vite root (the config's folder) and config; the
    // Blastfile's folder is the root of every other Node boot.
    let declared = manifest
        .vite()
        .map(|vite| {
            vite_root(&config.manifest_dir, vite.config.as_deref()).map_err(|err| refuse(&err))
        })
        .transpose()?;
    let project = match &declared {
        Some(root) => root.folder.clone(),
        None => absolute(&config.manifest_dir).map_err(|err| refuse(&err))?,
    };
    // `ADR-0018` point 6: Vite runs only under `dev`, and only where the project
    // installs it (a file that names `entrypoint vite` was checked by stage 0). A
    // production or `check` boot is `Serve` by construction.
    let mode = if dev.is_some() && (declared.is_some() || vite_project(&project)) {
        NodeMode::Vite
    } else {
        NodeMode::Serve
    };
    // `#578`: a Vite boot imports Vite from the folder the search finds from the project (its own
    // `node_modules`, or a workspace root's above it), the same search stage 0 judged. A served
    // boot never looks, and production never reaches this line with `Vite`.
    let install = (mode == NodeMode::Vite)
        .then(|| vite_install(&project).ok_or_else(|| refuse(&not_installed(&project))))
        .transpose()?;
    // Only Vite can answer a view with no entry: a served view has nothing to import.
    if config.node_entryless && (dev.is_none() || mode != NodeMode::Vite) {
        return Err(refuse(
            &"the Blastfile names no entrypoint, and only `blastit dev` on a project with Vite installed can answer that",
        ));
    }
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
    let entry = named
        .map(|entry| absolute(&project.join(entry)).map_err(|err| refuse(&err)))
        .transpose()?;
    // A file that is not there is refused here, in every mode (`#650`). A served view's pin
    // fails with the same OS error a little later, but a Vite boot never reads the entry, so
    // without this check a missing file was not reported at all.
    if let (Some(name), Some(entry)) = (named, &entry)
        && let Err(err) = std::fs::metadata(entry)
    {
        return Err(BindRefusal {
            message: format!("entrypoint node {name:?}: entry {}: {err}", entry.display()),
            os_error: err.raw_os_error(),
        });
    }
    let binary = absolute(&handoff.binary).map_err(|err| refuse(&err))?;
    let shim = absolute(&handoff.shim).map_err(|err| refuse(&err))?;
    // The boot's own uid, read at this composition point (the same euid stage 0 saw:
    // `execve` keeps it), and passed in: the Node view never asks the process for it.
    let identity = BootIdentity {
        privileges,
        init_uid: crate::stage0::current_uid(),
    };
    // No entry means Vite answers every request (`node_entryless`), which is a Vite boot by
    // the refusal above. Its form is the `entrypoint vite` the file declares, or the shortcut.
    let vite = install.as_deref().map(|install| match &declared {
        Some(root) => ViteBoot::Declared {
            config: root.config.as_deref(),
            install,
        },
        None => ViteBoot::Shortcut { install },
    });
    // `blastit dev` is the one surface whose refusals may name the entry's own error (the developer's
    // code, `#398`): decided here, from the `Dev` this boot was given. Production stays `Production`.
    let surface = if dev.is_some() {
        Surface::Dev
    } else {
        Surface::Production
    };
    let runtime = match (&entry, vite) {
        (Some(entry), vite) => NodeRuntime::prepare_in_mode(&binary, &shim, entry, identity, vite),
        (None, Some(form)) => NodeRuntime::prepare_vite(&binary, &shim, identity, form),
        (None, None) => {
            return Err(refuse(
                &"the Blastfile names no entrypoint, and no Vite project is set up to serve it; run blastit dev on a project with Vite installed",
            ));
        }
    }
    .map_err(|err| refuse(&err))?
    .with_surface(surface);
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

fn absolute(path: &Path) -> io::Result<PathBuf> {
    std::path::absolute(path)
}
