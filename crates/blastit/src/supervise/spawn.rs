//! `SPAWN`: forking one view child for a route, and recording it once forked
//! (§4.3, §4.5). Which runtime forks is boot data on the slot, never a question
//! about the request.

use std::os::fd::{AsFd, OwnedFd};

use blastit_events::{Component, Event, EventKind, ManifestWarning};
use blastit_frame::{Ctl, Frame};
use blastit_scheduler::RouteInfo;
use blastit_sys::{Pid, Signal, kill};

use crate::dev_reload::{self, Class, EndId};
use crate::logs::{LineBuffer, Pipe};

use super::Source;
use super::Supervisor;
use super::children::{ChildTable, ViewChild};
#[cfg(feature = "php")]
use blastit_view::spawn::ForkProtocol;
#[cfg(any(feature = "php", feature = "python"))]
use blastit_view::spawn::SpawnContext;

/// How many extra processes a view's uid may have beyond its workers.
///
/// `ARCHITECTURE.md` §7.2 allows one unit of margin because gVisor leaves the
/// main thread out of the count; sixteen keeps the same headroom
/// `crates/blastit-view-php/` installs in `RLIMIT_NPROC`. Unifying the two
/// constants is a follow-up: that module is `php`-gated and private.
const VIEW_PROCESS_MARGIN: u32 = 16;

/// Whether init may fork one more worker for `route` (§4.5).
///
/// `ceiling` is `view_worker_cap() + VIEW_PROCESS_MARGIN`: init is the process
/// holding root or `CAP_KILL`, so it keeps a bound of its own rather than
/// forking purely on a less-privileged component's accounting. The scheduler
/// never legitimately asks for more, and `RLIMIT_NPROC` is absent under
/// `blastit dev`.
fn may_fork(children: &ChildTable, route: usize, ceiling: u32) -> bool {
    children.count_for(route) < ceiling
}

/// Where a view starts and whether its uid drops: `dev` keeps the caller's uid and
/// names the directory by slot, production names it by uid (`R19`, `R20`). Every
/// view takes this decision here, so a `SPAWN` and the Node boot probe agree on it.
pub(crate) fn view_home(
    dev: Option<&crate::dev_learn::Dev>,
    index: usize,
    uid: u32,
) -> (std::path::PathBuf, bool) {
    match dev {
        Some(dev) => (dev.view_dir(index), false),
        None => (crate::config::view_dir(uid), true),
    }
}

/// `RLIMIT_NPROC` for a view: its worker cap plus the supervisor's margin where the
/// privileges drop, and `None` under `dev`, which shares the caller's uid (`R21`).
#[cfg(feature = "node")]
pub(crate) fn view_nproc(worker_cap: u32, drop_privileges: bool) -> Option<u64> {
    drop_privileges.then(|| u64::from(worker_cap.saturating_add(VIEW_PROCESS_MARGIN)))
}

/// What one view fork is for: the slot's data, its scratch directory, and its
/// report socket (which the WSGI arm takes and the PHP arm has none of).
struct Spawn<'a> {
    /// Which route slot is being forked (`SPAWN`'s route).
    index: usize,
    /// Route metadata and target uid.
    info: &'a RouteInfo,
    /// Whether the route's filter keeps `AF_INET`/`AF_INET6` (§7.3).
    egress: bool,
    /// Private scratch directory (`HOME`, `TMPDIR`, `chdir`).
    dir: &'a std::path::Path,
    /// `true` in production (`setresuid` + `RLIMIT_NPROC`), `false` in `dev`.
    drop_privileges: bool,
    /// The dev-only loaded-file report, when this slot has one.
    report: ViewReport,
}

/// What `spawn_now` hands the view fork: its own report socket, or nothing.
///
/// One shape for both backends, and it is the transport's own
/// [`blastit_view::LoadedReport`] — the write end of a `SOCK_DGRAM` socketpair
/// and the source its batches name, so neither fork converts anything at its
/// boundary. `None` is every boot with nothing to report to — production,
/// `check`, `--no-reload`.
type ViewReport = Option<blastit_view::LoadedReport>;

/// A freshly forked worker of either runtime, as the parent sees it.
/// `ForkedView` (WSGI) and `ForkedPhpView` (embedded PHP) describe the same
/// five things, so the supervisor's bookkeeping — `SPAWNED`, the two log pipes,
/// the pid maps, the `process.spawned` event — is written once instead of once
/// per backend (§4.3).
pub(crate) struct Forked {
    pub(crate) pid: Pid,
    pub(crate) scheduler_end: OwnedFd,
    pub(crate) stdout: OwnedFd,
    pub(crate) stderr: OwnedFd,
    pub(crate) fork_ms: f64,
}

#[cfg(feature = "python")]
impl From<crate::py_view::ForkedView> for Forked {
    fn from(view: crate::py_view::ForkedView) -> Self {
        Self {
            pid: view.pid,
            scheduler_end: view.scheduler_end,
            stdout: view.stdout,
            stderr: view.stderr,
            fork_ms: view.fork_ms,
        }
    }
}

#[cfg(feature = "php")]
impl From<blastit_view_php::ForkedPhpView> for Forked {
    fn from(view: blastit_view_php::ForkedPhpView) -> Self {
        Self {
            pid: view.pid,
            scheduler_end: view.scheduler_end,
            stdout: view.stdout,
            stderr: view.stderr,
            fork_ms: view.fork_ms,
        }
    }
}

impl<'a> Supervisor<'a> {
    /// `SPAWN`: fork a view process for `route` and answer `SPAWNED` (§4).
    ///
    /// Each worker gets its own `view.chan` from its own `socketpair`, and
    /// sharing the route's scratch directory is the pool's design, so a route
    /// may own several processes: there is no held `SPAWN` any more. What is
    /// kept is init's own fork bound — see [`may_fork`] — because the scheduler
    /// must not be the only thing deciding how many processes init holds.
    pub(super) fn spawn(&mut self, route: u32) {
        // A cycle has asked every view to retire and may replace this image:
        // forking a view now would fork the **old** pre-fork heap after the reload,
        // which is exactly the mixed-version bug the cycle exists to prevent. The
        // `SPAWN` is held rather than refused: a refusal reaches the scheduler as a
        // failed fork (a warning and a backoff) for a route that failed nothing.
        // [`Supervisor::resume_held_spawns_when_idle`] forks it once the old topology
        // serves again, and the replacement image drops it when the cycle execs.
        if self.reloading {
            if !self.held_spawns.contains(&route) {
                self.held_spawns.push(route);
            }
            return;
        }
        let index = route as usize;
        let Some(info) = self.routes.get(index).cloned() else {
            self.fail(&format!("ctl.chan: SPAWN for unknown route {route}"));
        };
        let ceiling = self
            .cfg
            .view_worker_cap()
            .saturating_add(VIEW_PROCESS_MARGIN);
        if !may_fork(&self.children, index, ceiling) {
            self.emitter.emit(&Event::now(
                Component::Init,
                EventKind::ManifestWarning(ManifestWarning::new(format!(
                    "SPAWN for route {route} refused: {ceiling} processes already live for it"
                ))),
            ));
            self.send_spawn_refused(route);
            return;
        }
        self.spawn_now(index, &info);
    }

    /// Forks the view for `index`, hands its channel over, and records it.
    ///
    /// Which runtime to fork is **boot data**, not a question asked here: a
    /// slot with a [`blastit_view_php::pinning::PhpBinding`] forks the embedded-PHP worker
    /// (`ADR-0010` §1) and every other slot the WSGI zygote. The binding was
    /// verified at boot (`st_dev`/`st_ino` against stage 0's record), so a
    /// `SPAWN` can only ever start the runtime this boot already admitted.
    fn spawn_now(&mut self, index: usize, info: &RouteInfo) {
        let egress = self.egress.get(index).copied().unwrap_or(false);
        // Production gives each route its own uid and `<scratch>/views/<uid>`;
        // `dev` gives every view the caller's uid and names the directory by
        // route index instead (`R19`, `R20`).
        let (dir, drop_privileges) = view_home(self.dev.as_ref(), index, info.uid);
        // A save can land before the watcher's debounce fired, or
        // before this boot's very first request. A PHP worker forked from a
        // stale `EntryPin` answers every request with "changed since this boot
        // recorded it", so the entry is recorded again here — and a refusal (a
        // file mid-save, or a symlink out of the tree) is one warning, never a
        // failed boot. With no watcher (`--no-reload`, or
        // `fanotify` refused with an `EPERM`: a seccomp filter, or on kernels
        // before 5.13 a missing capability) nothing will ever report the save, so the boot's pin stands and no repin runs.
        #[cfg(feature = "php")]
        if self.dev.is_some() && self.reload.is_some() {
            let mut refusal: Option<String> = None;
            if let Some(binding) = self.php.get_mut(index).and_then(Option::as_mut)
                && !binding.entry_is_current()
            {
                let root = binding.document_root.clone();
                let declared = binding.declared_entry.clone();
                if let Err(message) = binding.repin_entry(&root, &declared) {
                    refusal = Some(message);
                }
            }
            if let Some(message) = refusal {
                self.warn(message);
            }
        }
        // The view's report socket, created **before** the fork so its read end
        // is in the supervisor's poll set before the child could send its boot
        // batch, and a fresh reporter per boot (§4.4).
        let (report, end) = match self.open_report(index) {
            Ok(pair) => pair,
            Err(err) => {
                self.emitter.emit(&Event::now(
                    Component::Init,
                    EventKind::ManifestWarning(ManifestWarning::new(format!(
                        "live reload: a report socket for route {:?}: {err}",
                        info.name
                    ))),
                ));
                self.send_spawn_refused(index as u32);
                return;
            }
        };
        let child = match self.fork_view(Spawn {
            index,
            info,
            egress,
            dir: &dir,
            drop_privileges,
            report,
        }) {
            Ok(child) => child,
            Err(err) => {
                // Never `fail`: one route's resource exhaustion is not the
                // tree's. The SPAWN is still owed an answer, so the scheduler
                // frees the slot and backs this route's growth off (§4.7).
                self.emitter.emit(&Event::now(
                    Component::Init,
                    EventKind::ManifestWarning(ManifestWarning::new(format!(
                        "forking a view for route {:?}: {err}",
                        info.name
                    ))),
                ));
                // The end was registered for a worker that never existed: it
                // goes now, or it would sit in the poll set for the boot's life.
                self.revoke_report(end);
                self.send_spawn_refused(index as u32);
                return;
            }
        };
        self.record_view(index, info, child, end);
    }

    /// Registers this worker's own report end with the reload policy, or
    /// returns `None` when there is nothing to report to.
    ///
    /// `None` is every production boot, `check` and a dev boot with reload off.
    /// Both backends report — a WSGI view's loader and a PHP worker's file sink
    /// are the same wire — so a slot gets its socket whatever runtime serves it.
    /// Each fork gets a fresh socket and a fresh end: a route's pool is several
    /// ends of one source, and the end is the one thing this pid's exit may
    /// revoke.
    fn open_report(&mut self, index: usize) -> std::io::Result<(ViewReport, Option<EndId>)> {
        let Some(source) = u16::try_from(index).ok() else {
            return Ok((None, None));
        };
        let Some(reload) = self.reload.as_mut() else {
            return Ok((None, None));
        };
        let (read, write) = dev_reload::report_socket()?;
        let end = reload
            .policy()
            .reports()
            .register(read.into(), source, Class::Loaded, false);
        Ok((
            Some(blastit_view::LoadedReport {
                socket: write,
                source,
            }),
            Some(end),
        ))
    }

    /// Forks the `SPAWN`s a cycle held, once the old topology serves again: no
    /// reload is draining, no cycle is in progress and no probe is checking a save.
    /// An abandoned drain whose one retry is also refused or abandoned ends here,
    /// and so does a refused check. A retry that is still checking or draining keeps
    /// them held, since its `Ctl::Reload` would retire a view forked now. Nothing is
    /// forked during shutdown.
    pub(super) fn resume_held_spawns_when_idle(&mut self) {
        if self.reloading
            || self.cycle.is_some()
            || self.probe.is_some()
            || self.shutting_down
            || self.held_spawns.is_empty()
        {
            return;
        }
        for route in std::mem::take(&mut self.held_spawns) {
            self.spawn(route);
        }
    }

    /// `SPAWNED` with pid 0 is the one answer that names no process: this
    /// `SPAWN` could not be honoured (`ADR-0015` decision 8).
    fn send_spawn_refused(&mut self, route: u32) {
        self.send_ctl(&Ctl::Exited {
            route,
            pid: 0,
            status: blastit_frame::ExitStatus::Code(1),
        });
    }

    /// Forks the worker this slot was assigned at boot (§4.3).
    ///
    /// The PHP arm reads the binding the boot stored; the WSGI arm is the
    /// zygote. Neither is reached by asking what backend a request is — the
    /// scheduler sends `SPAWN { route }` and the slot's own data decides.
    fn fork_view(&self, spawn: Spawn<'_>) -> std::io::Result<Forked> {
        let Spawn {
            index,
            info,
            egress,
            dir,
            drop_privileges,
            report,
        } = spawn;
        // `ADR-0018`: a Node slot is forked by its own module (identity, environment,
        // protocol), and takes the report end as it is.
        #[cfg(feature = "node")]
        if let Some(boot) = self.node.as_ref().filter(|boot| boot.serves(index)) {
            let slot = crate::node_view::NodeSlot {
                index,
                info,
                plans: &self.plans,
                egress,
                dir,
                nproc: view_nproc(self.cfg.view_worker_cap(), drop_privileges),
                limits: self.limits,
                mask: self.mask,
                hooks: self.hooks,
                report,
            };
            return boot.fork_slot(slot).map_err(|err| {
                std::io::Error::other(format!("forking the Node view for {:?}: {err}", info.name))
            });
        }
        #[cfg(feature = "php")]
        if let Some(binding) = self.php.get(index).and_then(Option::as_ref) {
            // The same wire the WSGI arm gets, and the same value
            // (the PHP worker's sink is the other half): the worker reports the
            // files each request included, and its first batch is the source's
            // `boot` set.
            // `view-crates-architecture` §4.4 D2: the boot data travels as
            // values. The identity and the filter are the binding's — the two
            // stage 1 decided when it built this slot (`PhpSlot`) — so a fork
            // cannot be given a pair the boot did not verify.
            let forker = |protocol| crate::forking::fork_for(protocol, self.hooks);
            return blastit_view_php::fork_php_view(
                blastit_view_php::PhpViewSpawn {
                    ctx: SpawnContext {
                        route: info.name.clone(),
                        uid: info.uid,
                        frame_limits: self.limits,
                        rlimits: blastit_sys::Rlimits {
                            // `dev` shares one uid with every other process of
                            // the caller, where `RLIMIT_NPROC` would cap the
                            // developer's whole session (`R21`, `ADR-0001`).
                            nproc: drop_privileges.then(|| {
                                self.cfg
                                    .view_worker_cap()
                                    .saturating_add(blastit_view_php::spawn::VIEW_PROCESS_MARGIN)
                                    as u64
                            }),
                            nofile: Some(blastit_view_php::spawn::VIEW_NOFILE),
                            core_zero: true,
                        },
                        privileges: binding.privileges,
                        filter: binding.filter,
                        egress,
                        mask: self.mask,
                    },
                    binding,
                    protocol: if self.hooks.is_some() {
                        ForkProtocol::InterpreterLive
                    } else {
                        ForkProtocol::NoInterpreter
                    },
                    loaded: report,
                },
                &forker,
            )
            .map(Forked::from)
            .map_err(|err| {
                std::io::Error::other(format!("forking the PHP view for {:?}: {err}", info.name))
            });
        }
        #[cfg(feature = "python")]
        {
            // `view-crates-architecture` §4.4 D2: the root maps its own
            // configuration into the view crate's values — this is the one
            // place that knows both crates, so no view crate has to name
            // `Config` or `RouteInfo`.
            //
            // The two per-slot vectors are built by stage 1 for exactly these
            // routes, so a missing entry is a boot bug: the fork is refused
            // rather than inventing an identity stage 1 did not decide.
            let (Some(privileges), Some(filter)) = (
                self.plans.privileges.get(index).copied(),
                self.plans.filter.get(index).copied(),
            ) else {
                return Err(std::io::Error::other(format!(
                    "route {:?} (slot {index}): this boot has no view child plan for the slot, \
                     so no identity or filter was decided for it",
                    info.name
                )));
            };
            let ctx = SpawnContext {
                route: info.name.clone(),
                uid: info.uid,
                frame_limits: self.limits,
                rlimits: blastit_sys::Rlimits {
                    // `dev` shares one uid with every other process of the
                    // caller, where `RLIMIT_NPROC` would cap the developer's
                    // whole session (`R21`, `ADR-0001`).
                    nproc: drop_privileges.then(|| {
                        self.cfg
                            .view_worker_cap()
                            .saturating_add(crate::py_view::VIEW_PROCESS_MARGIN)
                            as u64
                    }),
                    nofile: Some(crate::py_view::VIEW_NOFILE),
                    core_zero: true,
                },
                privileges,
                filter,
                egress,
                mask: self.mask,
            };
            // The handle carries the three fork hooks and the vtable: the
            // shim's `serve_view` is the child's whole entry (§1.2.1).
            let runtime = self.runtime.ok_or_else(|| {
                std::io::Error::other(format!(
                    "route {:?} (slot {index}): ctl.chan asked for a view but this boot \
                     preloaded no interpreter",
                    info.name
                ))
            })?;
            crate::py_view::fork_view(
                runtime,
                crate::py_view::ViewSpawn {
                    ctx,
                    script_name: crate::config::mount_point(self.cfg.script_name.as_deref()),
                    max_threads: self.cfg.view_worker_cap(),
                    dir: dir.to_path_buf(),
                    loaded: report,
                },
            )
            .map(Forked::from)
            .map_err(|err| std::io::Error::other(format!("forking a view: {err}")))
        }
        #[cfg(not(feature = "python"))]
        {
            // A `python`-less build has no WSGI worker to fork. It cannot happen
            // from a boot this build accepts: the routes that would ask for one
            // were refused before a listener was bound
            // ([`crate::stage0::no_python_support`]). Failing the boot keeps it
            // true: a scheduler that asks anyway is one the manifest gate never
            // admitted.
            let _ = (dir, drop_privileges, egress, report);
            Err(std::io::Error::other(format!(
                "route {:?} (slot {index}): ctl.chan asked for a view and this blastit build \
                 has no Python worker runtime",
                info.name
            )))
        }
    }

    /// Tells the scheduler where the new view is, then records the process and
    /// its two log pipes (§3, §4).
    fn record_view(&mut self, index: usize, info: &RouteInfo, child: Forked, end: Option<EndId>) {
        let route = index as u32;
        // The scheduler's end of `view.chan` travels next to `SPAWNED` (§3).
        let mut bytes = Vec::new();
        if let Err(err) = self.limits.encode(
            &Frame::Ctl(Ctl::Spawned {
                route,
                pid: child.pid.as_raw() as u32,
            }),
            0,
            &mut bytes,
        ) {
            let _ = kill(child.pid, Signal::KILL);
            self.fail(&format!("encoding SPAWNED: {err}"));
        }
        self.send_spawned(&bytes, child.scheduler_end.as_fd());
        drop(child.scheduler_end);

        self.sources.push(Source {
            fd: child.stdout,
            pipe: Pipe::Stdout {
                component: Component::View,
                route: Some(info.name.clone()),
            },
            lines: LineBuffer::new(),
        });
        self.sources.push(Source {
            fd: child.stderr,
            pipe: Pipe::Stderr {
                component: Component::View,
                route: Some(info.name.clone()),
            },
            lines: LineBuffer::new(),
        });
        self.children.insert(
            child.pid.as_raw(),
            ViewChild {
                route: index,
                uid: info.uid,
                end,
            },
        );

        let event = Event::now(
            Component::Init,
            EventKind::ProcessSpawned(blastit_events::ProcessSpawned::new(
                child.pid.as_raw() as u32,
                info.uid,
                child.fork_ms,
            )),
        )
        .with_route(info.name.clone());
        self.emitter.emit(&event);
    }
}
