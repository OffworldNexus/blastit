//! The supervisor: init's event loop after the `ready` event (§2.1, §4, §8).
//!
//! One `poll(2)` over everything init owns:
//!
//! ```text
//! signal fd │ ctl.chan │ dbproxy/http/scheduler events + stdout + stderr
//!           │          │ every live view's stdout + stderr
//! ```
//!
//! * **`SIGCHLD`** → a `waitpid` loop. A view's exit is reported to the
//!   scheduler as `EXITED` and logged as `process.exited`; the exit of http,
//!   scheduler or dbproxy is fatal, because a half-started sandbox is worse than
//!   a crash loop the platform can see (§8).
//! * **`SPAWN`** → the zygote forks a view and answers `SPAWNED` with the
//!   scheduler's end of `view.chan` by `SCM_RIGHTS`
//!   ([`blastit_view_python::zygote`]).
//! * **`RETIRE`** → `SIGKILL` that view. Views are retired when the scheduler
//!   finds them idle, over their request cap or damaged (§2.4); the scheduler
//!   logs `process.retired` itself, and init reports the exit when it is reaped.
//! * **`SIGTERM`/`SIGINT`** → `DRAIN` to the scheduler, wait for it or for
//!   `BLASTIT_GRACEFUL_TIMEOUT`, then `SIGTERM` and finally `SIGKILL` whatever
//!   is left, and exit `0` (§8).
//! * **log pipes** → complete lines become `app.output` events, or a forwarded
//!   event whose `component` and `route` are restamped from the pipe (§8.1).
//!
//! init is single-threaded and holds the GIL for the whole loop: nothing else
//! could want it, and the zygote needs it to fork.

mod children;
mod ctl;
mod cycle;
mod dispatch;
mod forked;
mod handoff;
mod held;
pub(crate) mod load_probe;
mod policy;
mod reexec;
mod reload;
mod retry;
mod shutdown;
mod spawn;

use children::ChildTable;
use cycle::Cycle;
#[cfg(feature = "node")]
pub(crate) use forked::Forked;
pub(crate) use handoff::receive_manifest;
pub(crate) use policy::policy_pairs;
#[cfg(feature = "python")]
pub use reload::open_preload_report;
pub use reload::{announce_reload, boot_reload};
pub(crate) use reload::{reload_stopped, reload_unavailable};
use shutdown::Shutdown;
#[cfg(feature = "node")]
pub(crate) use spawn::{view_home, view_nproc};

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::CString;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use blastit_events::{Component, Event, EventKind, ManifestWarning, ReloadCheck};
use blastit_frame::{Decoder, Limits};
use blastit_scheduler::RouteInfo;
use blastit_sys::{SignalFd, SignalMask};

use crate::config::Config;
use crate::dev_reload::Reload;
use crate::logs::{Emitter, LineBuffer, Pipe};
#[cfg(any(feature = "php", feature = "node"))]
use crate::py::PyForkHooks;
#[cfg(feature = "python")]
use crate::py::PyRuntime;
use crate::stage1::ViewChildPlans;

/// One descriptor in the poll set, with what to do with its bytes.
struct Source {
    fd: OwnedFd,
    pipe: Pipe,
    lines: LineBuffer,
}

/// The three pipes one component sends its events and output on.
pub struct ComponentPipes {
    /// The events pipe's read end.
    pub events: OwnedFd,
    /// The stdout pipe's read end.
    pub stdout: OwnedFd,
    /// The stderr pipe's read end.
    pub stderr: OwnedFd,
}

/// What one reload cycle re-execs this image with (§4.6 step 6).
///
/// `config` is the exact byte string stage 0 wrote into `--config-fd` on this
/// image's boot, re-supplied through a fresh pipe; `program` is the stage-1
/// program prefix this image was started with (`/proc/self/cmdline` up to the
/// first `--stage=1` token, or the handover stage 0 recorded), so a wheel
/// re-execs `python -I -m blastit` and a standalone binary re-execs itself —
/// never `/proc/self/exe`, which for a wheel is the interpreter.
#[derive(Clone)]
pub struct ReloadSource {
    /// The configuration document bytes this image received.
    pub config: Vec<u8>,
    /// `argv[0..]` of the stage-1 program, without the stage-1 arguments.
    pub program: Vec<CString>,
    /// `--dev-root`: the runtime root this boot adopted.
    pub dev_root: PathBuf,
    /// `--dev-host`: the address `http` already owns.
    pub dev_host: String,
    /// The load probe's clock: `BLASTIT_PROBE_TIMEOUT_MS`, the limit the boot's own
    /// watchdog uses (#513). Only a build with `python` starts a probe, so only it reads
    /// this.
    #[cfg_attr(not(feature = "python"), allow(dead_code))]
    pub load_limit: std::time::Duration,
}

/// The descriptors the adoption document names, captured before the pipes are
/// moved into the poll sources (§4.6 step 6).
struct ComponentFds {
    pid: i32,
    stdout: RawFd,
    stderr: RawFd,
    events: RawFd,
}

/// Everything the new image adopts instead of creating (§4.6 step 7).
///
/// Built once, at boot, from the components this image forked: their pids, the
/// read ends of their log pipes, the scheduler's end of `http.chan`, the
/// `--learn` channels, the dev policy socket end and the Python handoff
/// descriptors. `None` on every boot that cannot cycle (production, `check`,
/// `--no-reload`).
///
/// The scheduler's end of `http.chan` is kept open while a cycle can still adopt
/// `http`, so `http`'s peer survives the scheduler a cycle stops. A shutdown
/// releases it once the scheduler is gone (`shutdown.rs`): until init lets go,
/// `http` never reads end-of-file and never finishes its last responses.
struct Adoption {
    http: ComponentFds,
    dbproxy: Option<ComponentFds>,
    chan: Option<OwnedFd>,
    learn: Option<(RawFd, Option<RawFd>)>,
    policy: Option<OwnedFd>,
    /// The `(libpython, shim)` descriptors this image inherited from stage 0,
    /// kept open (with `FD_CLOEXEC` set) until `exec_cycle` clears it for the
    /// next `execve` (design §1.2.1 item 6). The single `OwnedFd` owner on this
    /// side of the barrier: `stage1::Adoption` carries the raw numbers only.
    py_fds: Option<(OwnedFd, OwnedFd)>,
}

/// What stage 1 hands the supervisor.
pub struct Parts<'a> {
    /// The configuration, already parsed.
    pub cfg: Config,
    /// Frame limits of every channel.
    pub limits: Limits,
    /// One entry per manifest route, in routing order.
    pub routes: Vec<RouteInfo>,
    /// One entry per route slot, in routing order: the embedded-PHP worker this
    /// slot forks, or `None` for a WSGI slot (`ADR-0010` §1, design §4.3).
    ///
    /// Built and verified at boot by
    /// [`blastit_view_php::pinning::boot_bindings`], so the `SPAWN` path is a
    /// lookup and never a question about the backend kind.
    #[cfg(feature = "php")]
    pub php: Vec<Option<blastit_view_php::PhpBinding>>,
    /// One entry per manifest route, in routing order: whether its view may
    /// reach the network (§7.3).
    pub egress: Vec<bool>,
    /// The Node half of this boot (`ADR-0018`), when the file declares a Node view.
    #[cfg(feature = "node")]
    pub node: Option<crate::node_view::NodeBoot>,
    /// One entry per manifest route, in routing order: the identity and the
    /// filter its view child is forked with (`view-crates-architecture` §4.4
    /// D1), decided by stage 1 where the boot mode exists. Laid out in every
    /// build; only the WSGI fork reads it.
    pub plans: ViewChildPlans,
    /// The composition root's whole handle on the preloaded interpreter
    /// (design §1.2.1 item 2): the opaque zygote, the three `PyOS_*Fork` hooks
    /// and the frozen vtable. Only a build with an interpreter has one, and
    /// only a WSGI view is forked from it.
    #[cfg(feature = "python")]
    pub runtime: Option<PyRuntime<'a>>,
    /// A build with no interpreter holds no runtime, and `PyRuntime` is the only
    /// user of `'a` in that shape: the marker is what keeps `Parts<'a>` a legal
    /// type there without inventing a second struct (and is never read).
    #[cfg(not(feature = "python"))]
    pub _runtime: std::marker::PhantomData<&'a ()>,
    /// The `(libpython, shim)` descriptors this image inherited from stage 0,
    /// when it may reload: `exec_cycle` hands them to the replacement instead of
    /// re-opening the objects by path (§1.2.1 item 6).
    pub py_fds: Option<(OwnedFd, OwnedFd)>,
    /// init's end of `ctl.chan`.
    pub ctl: OwnedFd,
    /// The signalfd init listens on.
    pub signals: SignalFd,
    /// The mask `signals` replaced, for every forked child.
    pub mask: SignalMask,
    /// The components that were forked, with the pipes they log on.
    pub components: BTreeMap<i32, (Component, ComponentPipes)>,
    /// The `blastit dev` runtime root, when this is a dev boot (`R20`).
    pub dev: Option<crate::dev_learn::Dev>,
    /// The `dev --learn` observation and attribution channels (`R29`).
    pub learn: Option<crate::dev_learn::Learn>,
    /// The one live-reload watcher of this boot (`ADR-0014`), when `dev` has
    /// reload on. `None` for every production boot, for `check`, and for a dev
    /// boot with reload off. A `php`-only standalone build gets one too: a PHP
    /// worker needs no interpreter, so its saves are served by repinning the
    /// entry.
    ///
    /// It is the live-reload gate **itself**: a boot with no
    /// watcher — `--no-reload`, or a `fanotify` group that could not start (an
    /// `EPERM`: a seccomp filter or, on kernels < 5.13, a missing capability) —
    /// has nothing that
    /// will ever report the save, so the boot's `EntryPin` has to stand.
    pub reload: Option<Reload>,
    /// What a reload **cycle** re-execs with (§4.6 step 6). `Some` only on a
    /// dev boot with reload on; the reload cycle has no other way to rebuild the
    /// pre-fork heap while keeping `:8080`.
    pub reload_source: Option<ReloadSource>,
    /// The scheduler's end of `http.chan`, kept open on a dev boot with reload
    /// on so `http`'s peer survives the scheduler the cycle stops (§4.6 step 5).
    pub chan: Option<OwnedFd>,
    /// This image's end of the dev-only dbproxy policy socket
    /// (`--dev-policy-fd`). Carried into the adoption document; the refresh
    /// itself is the policy channel's.
    pub policy: Option<OwnedFd>,
    /// The `(route, proxy)` pairs dbproxy's **listeners** were bound for at boot
    /// (`§4.8`): the set a save's document is compared against, so a store that
    /// is added or removed is one `manifest.warning` naming the restart instead
    /// of a silent refusal. Filled by stage 1 from the manifest it parsed.
    pub boot_pairs: BTreeSet<(String, String)>,
    /// The `--learn` descriptor numbers, for the adoption document.
    pub learn_fds: Option<(RawFd, Option<RawFd>)>,
}

/// The supervisor of all of blastit's processes.
pub struct Supervisor<'a> {
    cfg: Config,
    limits: Limits,
    routes: Vec<RouteInfo>,
    /// One entry per route slot: the PHP worker it forks, decided at boot
    /// (`ADR-0010` §1). Empty slots are WSGI views.
    #[cfg(feature = "php")]
    php: Vec<Option<blastit_view_php::PhpBinding>>,
    /// Whether each route's view may reach the network: only the view fork
    /// reads it, and only a build with an interpreter forks one.
    egress: Vec<bool>,
    /// The Node half of this boot: the pinned `node`, shim, bootstrap and entry.
    #[cfg(feature = "node")]
    node: Option<crate::node_view::NodeBoot>,
    /// The identity and the filter each route's view child is forked with
    /// (`view-crates-architecture` §4.4 D1), from stage 1 — the only place the
    /// boot mode exists. Read by the WSGI fork alone.
    #[cfg_attr(not(feature = "python"), allow(dead_code))]
    plans: ViewChildPlans,
    /// The composition root's handle on the preloaded interpreter, in a build
    /// that has one.
    #[cfg(feature = "python")]
    runtime: Option<PyRuntime<'a>>,
    /// The live interpreter's fork protocol, injected by stage 1 (§1.2.1);
    /// `None` for a PHP/static image. Only the PHP view fork reads it.
    #[cfg(any(feature = "php", feature = "node"))]
    hooks: Option<PyForkHooks<'a>>,
    emitter: &'a Emitter,
    ctl: Option<OwnedFd>,
    decoder: Decoder,
    sources: Vec<Source>,
    signals: SignalFd,
    /// The mask a forked view puts back: read by the view fork alone.
    mask: SignalMask,
    components: BTreeMap<i32, Component>,
    /// Every supervised view child, by pid: the one authority for which route
    /// owns a pid (`ADR-0015` decision 6).
    children: ChildTable,
    shutting_down: bool,
    shutdown: Shutdown,
    /// Where the sources start in the poll set: two when `ctl.chan` is polled.
    source_base: usize,
    /// The `blastit dev` runtime root, removed when the supervisor exits.
    dev: Option<crate::dev_learn::Dev>,
    /// The `dev --learn` observation pipe, attribution socket and collector.
    learn: Option<crate::dev_learn::Learn>,
    /// The one live-reload watcher of a `dev` boot with reload on (§4.1).
    ///
    /// Exactly one `Source` in the poll set, one armed deadline and no second
    /// event loop: a boot that never constructed it (production, `check`,
    /// `--no-reload`) costs the poll loop nothing. It is also the live-reload
    /// gate: while it is `None` no save may move a PHP `EntryPin`.
    reload: Option<Reload>,
    /// What a reload cycle re-execs with; `None` on every boot that cannot
    /// cycle (§4.6).
    reload_source: Option<ReloadSource>,
    /// The descriptors the adoption document names, or `None` when this boot
    /// did not fork the components a cycle adopts.
    adoption: Option<Adoption>,
    /// The cycle in flight, if any.
    cycle: Option<Cycle>,
    /// The load probe of a save that is being checked before it drains anything.
    probe: Option<load_probe::LoadProbe>,
    /// Whether the dev policy channel is left in a state this image cannot
    /// trust, so no later save may report a swap it did not get (§4.6 step 2).
    ///
    /// Set when a document was written but its ack never arrived (a timeout, a
    /// broken read or write): dbproxy may still be applying that document, so
    /// the next ack byte on the socket cannot be attributed to the next
    /// document. Every later save then emits the one warning and sends nothing,
    /// which is why the sentence ends "restart blastit dev".
    policy_out_of_step: AtomicBool,
    /// The `(route, proxy)` pairs dbproxy's listeners were bound for at boot
    /// (§4.8), read by [`Supervisor::changed_pairs`].
    boot_pairs: BTreeSet<(String, String)>,
    /// Whether this image is stopping its scheduler on purpose as part of a
    /// cycle (§4.6 step 5).
    ///
    /// Whether a draining cycle is in progress: from `Ctl::Reload` until the cycle
    /// execs the replacement or is abandoned. While it is set a `SPAWN` is held, not
    /// answered (`held.rs`). The scheduler's exit is expected only in the cycle's
    /// `Stopping` stage ([`Supervisor::scheduler_stopping`]).
    reloading: bool,
    /// The `SPAWN`s a draining cycle asked for and init holds (`held.rs`). They are
    /// forked once no cycle is in progress (an abandoned or refused cycle put the old
    /// topology back), and dropped with this image when the replacement takes over.
    held_spawns: Vec<u32>,
}

impl<'a> Supervisor<'a> {
    /// Builds the supervisor and registers every pipe it must drain.
    pub fn new(parts: Parts<'a>, emitter: &'a Emitter) -> Self {
        // The adoption snapshot is taken before the pipes move into `sources`:
        // the numbers stay valid because the `OwnedFd`s that own them live as
        // long as the supervisor, and a component that closed its pipe is fatal
        // outside a cycle anyway.
        let mut parts = parts;
        let adoption = match (&parts.reload_source, parts.chan.take()) {
            (Some(_), Some(chan)) => {
                let mut http: Option<ComponentFds> = None;
                let mut dbproxy: Option<ComponentFds> = None;
                for (pid, (component, pipes)) in &parts.components {
                    let fds = ComponentFds {
                        pid: *pid,
                        stdout: pipes.stdout.as_raw_fd(),
                        stderr: pipes.stderr.as_raw_fd(),
                        events: pipes.events.as_raw_fd(),
                    };
                    match component {
                        Component::Http => http = Some(fds),
                        Component::Dbproxy => dbproxy = Some(fds),
                        _ => {}
                    }
                }
                http.map(|http| Adoption {
                    http,
                    dbproxy,
                    chan: Some(chan),
                    learn: parts.learn_fds,
                    policy: match parts.policy.take() {
                        Some(policy) => {
                            // The supervisor writes a policy document and waits
                            // for one ack byte through `poll`, so this end must
                            // never block: a dbproxy that stopped reading has to
                            // be a 100 ms timeout, not an init that hangs (§4.6).
                            if let Err(err) =
                                rustix::fs::fcntl_setfl(&policy, rustix::fs::OFlags::NONBLOCK)
                            {
                                if let Some(dev) = &parts.dev {
                                    dev.cleanup();
                                }
                                crate::logs::fail(emitter, &format!("policy socket: {err}"));
                            }
                            Some(policy)
                        }
                        None => None,
                    },
                    py_fds: parts.py_fds.take(),
                })
            }
            _ => None,
        };
        let mut sources = Vec::new();
        let mut components = BTreeMap::new();
        for (pid, (component, pipes)) in parts.components {
            components.insert(pid, component);
            sources.push(Source {
                fd: pipes.stdout,
                pipe: Pipe::Stdout {
                    component,
                    route: None,
                },
                lines: LineBuffer::new(),
            });
            sources.push(Source {
                fd: pipes.stderr,
                pipe: Pipe::Stderr {
                    component,
                    route: None,
                },
                lines: LineBuffer::new(),
            });
            sources.push(Source {
                fd: pipes.events,
                pipe: Pipe::Events { component },
                lines: LineBuffer::new(),
            });
        }
        // `ctl.chan` is written from the reap path, so it must never block it:
        // a scheduler that stopped reading has to show up as a timeout, not as
        // an init that hangs. Only this end is affected; the scheduler's own
        // socket is a different open file description.
        if let Err(err) = rustix::fs::fcntl_setfl(&parts.ctl, rustix::fs::OFlags::NONBLOCK) {
            if let Some(dev) = &parts.dev {
                dev.cleanup();
            }
            crate::logs::fail(emitter, &format!("ctl.chan: {err}"));
        }
        Self {
            cfg: parts.cfg,
            limits: parts.limits,
            routes: parts.routes,
            #[cfg(feature = "php")]
            php: parts.php,
            egress: parts.egress,
            #[cfg(feature = "node")]
            node: parts.node,
            plans: parts.plans,
            #[cfg(feature = "python")]
            runtime: parts.runtime,
            // One owner: the hooks are the runtime's own three pointers (§1.2.1).
            // A build with no interpreter loaded none, so it has none.
            #[cfg(all(any(feature = "php", feature = "node"), feature = "python"))]
            hooks: parts.runtime.map(|runtime| runtime.hooks),
            #[cfg(all(any(feature = "php", feature = "node"), not(feature = "python")))]
            hooks: None,
            emitter,
            ctl: Some(parts.ctl),
            decoder: Decoder::new(parts.limits),
            sources,
            signals: parts.signals,
            mask: parts.mask,
            components,
            children: ChildTable::default(),
            shutting_down: false,
            shutdown: Shutdown::Serving,
            source_base: 2,
            dev: parts.dev,
            learn: parts.learn,
            reload: parts.reload,
            reload_source: parts.reload_source,
            adoption,
            cycle: None,
            probe: None,
            policy_out_of_step: AtomicBool::new(false),
            boot_pairs: parts.boot_pairs,
            reloading: false,
            held_spawns: Vec::new(),
        }
    }

    /// One `manifest.warning`, the shape every refusal of the cycle uses: one
    /// event, one sentence, and the previous topology keeps serving (§4.6).
    fn warn(&self, message: String) {
        self.emitter.emit(&Event::now(
            Component::Init,
            EventKind::ManifestWarning(ManifestWarning::new(message)),
        ));
    }

    /// One `reload.check` line: what `blastit dev` is doing now, at `info`. It is not a
    /// warning: nothing is refused by it.
    fn notice(&self, message: String) {
        self.emitter.emit(&Event::now(
            Component::Init,
            EventKind::ReloadCheck(ReloadCheck::new(message)),
        ));
    }

    /// Kills live children, removes an adopted `dev` runtime root (`R20`), and
    /// terminates init with a fatal event.
    fn fail(&mut self, message: &str) -> ! {
        self.kill_all();
        if let Some(dev) = &self.dev {
            dev.cleanup();
        }
        crate::logs::fail(self.emitter, message)
    }
}
