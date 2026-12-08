#![cfg_attr(not(feature = "python"), allow(unused_imports))]

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

use blastit_events::{Component, Level, Stream};
use blastit_manifest::{Manifest, RoutingTable, UidLayout};
use blastit_sys::{Signal, SignalFd, bind_tcp};

use crate::child::ChildIo;
use crate::config::LogFormat;
#[cfg(all(not(feature = "python"), feature = "php"))]
use crate::dev_reload::Class;
use crate::logs::{Colour, Emitter, output_event};
use crate::roles::SchedulerFds;
use crate::supervise::ComponentPipes;

#[cfg(feature = "python")]
use super::adopt::adopt_py_fds;
use super::adopt::{BootConfig, read_config};
use super::adopt::{dev_root_from_cmdline, stage1_program};
use super::serve::learn_routing_table;
#[cfg(feature = "python")]
use super::serve::serve;
use super::spawn::{
    SchedulerFork, component_limits, fork_scheduler, pair_ok, pipe_ok, read_memory,
    scheduler_config, view_child_plans,
};
use super::{Adoption, Options, fail, fail_refused};
use fork::{Launch, adopted_http, fork_http_child, handed_dbproxy};
#[cfg(not(feature = "python"))]
use no_interpreter::serve_without_interpreter;

mod dev_boot;
mod fork;
#[cfg(not(feature = "python"))]
mod no_interpreter;
#[cfg(feature = "php")]
mod php;
mod routes;
mod serving;

pub(super) use serving::Serving;

/// Runs stage 1. Never returns.
///
/// The universal binary is the only installation, so this image starts with no
/// interpreter and `dlopen`s the pinned one below (design §1.2.1 item 1).
pub fn run(options: Options, colour: Colour) -> ! {
    // The configuration itself is not known yet, so a failure here is JSON —
    // which carries no colour.
    let boot = Emitter::stdout(LogFormat::Json, Level::Info, Colour::PLAIN);
    // `blastit dev`: the runtime root stage 0 created, and the address http
    // binds. Adopted first so every fatal path in stage 1 — `read_config`,
    // `bind_tcp`, `fork`, `BLASTIT_APP` import — removes the verified `0700`
    // directory before `_exit(1)` (`R20`).
    let dev = match options.dev_root {
        Some(root) => {
            let host = options
                .dev_host
                .unwrap_or(std::net::IpAddr::from([127, 0, 0, 1]));
            match crate::dev_learn::Dev::adopt(root, host) {
                Ok(dev) => Some(dev),
                Err(err) => fail(&boot, None, &format!("blastit dev runtime root: {err}")),
            }
        }
        None => None,
    };
    #[cfg_attr(not(feature = "python"), allow(unused_variables))]
    let BootConfig {
        config,
        probe_timeout,
        bytes: config_bytes,
        restart,
    } = read_config(&boot, dev.as_ref(), options.config_fd);
    #[cfg(not(any(feature = "php", feature = "node")))]
    let _ = probe_timeout;
    // The replacement half of a reload (§4.6 step 6): read before anything is
    // bound, because an adoption document this image cannot honour refuses the
    // boot instead of quietly starting a second listener.
    let adopted = match options.dev_adopt_fd {
        Some(fd) => match Adoption::read(fd) {
            Ok(adoption) => Some(adoption),
            Err(message) => fail(&boot, dev.as_ref(), &message),
        },
        None => None,
    };
    let emitter = Emitter::stdout(config.log_format, config.log_level, colour);
    // §8.1: a setting that is deprecated is the operator's to hear about, once,
    // and the log is the only place blastit can say it. The decision comes from
    // stage 0's parsing and the sentences name variables, never values.
    for warning in &config.warnings {
        emitter.emit(
            &output_event(Component::Init, None, Stream::Stderr, warning.message())
                .with_level(Level::Warn),
        );
    }

    // A replacement serves the Blastfile text its cycle validated, handed over
    // on `--dev-manifest-fd`. Re-reading the path here would serve whatever a
    // later save left there, under grants pushed for the validated text, and a
    // half-written file would stop the replacement (§4.6 step 6, bug #467).
    let source = match (adopted.is_some(), options.dev_manifest_fd) {
        (true, Some(fd)) => match crate::supervise::receive_manifest(fd) {
            Ok(source) => source,
            Err(message) => fail(&emitter, dev.as_ref(), &message),
        },
        (true, None) => fail(
            &emitter,
            dev.as_ref(),
            "reload: the replacement image was started without its Blastfile",
        ),
        (false, _) => match crate::config::read_manifest(&config.manifest) {
            Ok(source) => source,
            Err(error) => fail(&emitter, dev.as_ref(), &error.sentence(&config.manifest)),
        },
    };
    let (manifest, _warnings) = match Manifest::parse_blastfile(&source, config.uid_base) {
        Ok(parsed) => parsed,
        Err(errors) => fail(&emitter, dev.as_ref(), &errors.to_string()),
    };
    // `#543`: production resolves an `entrypoint vite` as stage 0 did, so this process forks
    // the same views and mounts. `dev` keeps the file as written: Vite runs from source there.
    let manifest = match dev {
        Some(_) => manifest,
        None => match crate::stage0::resolve_production(&config.manifest_dir, manifest) {
            Ok((manifest, _)) => manifest,
            Err(message) => fail(&emitter, dev.as_ref(), &message),
        },
    };
    // Warnings are stage 0's: it reads and validates the manifest first, and
    // printing them twice would be noise (§8.1).
    //
    // `ADR-0011`: the gate stage 0 refuses with, repeated here
    // because this is the re-read. `config` carries the manifest's *path* and no
    // digest of what stage 0 approved, so a file swapped between the two stages
    // would otherwise serve a `body = "raw"` route stage 0 never saw. Gated on
    // `dev.is_none()` for the same reason stage 0 is: `blastit dev` is the local
    // simulation and keeps its warning, which stage 0 already printed.
    if dev.is_none()
        && let Err(message) = crate::stage0::raw_ingress_gate(&manifest)
    {
        fail(&emitter, dev.as_ref(), &message);
    }

    let limits = match config.limits() {
        Ok(limits) => limits,
        Err(err) => fail(&emitter, dev.as_ref(), &err.to_string()),
    };
    // §8 Sizing: the machine's memory decides how many view processes fit.
    // `total` is a constant, so it can be read before the fork and handed to
    // the scheduler; `used` is only meaningful after the app is preloaded, so
    // `load` takes a fresh reading of it. This is the one that warns when
    // memory cannot be read at all.
    let memory = read_memory(&emitter);
    let layout = UidLayout::new(config.uid_base);
    let learn = options.dev_obs_fd.is_some();
    let declared_routes = manifest.routes().len();
    // `ADR-0009` §5: stage 0 already refused such a boot, and this is the same
    // refusal one process later — stage 1 is the process that would have to fork
    // a view, so it repeats the gate rather than trusting a `--config-fd` it
    // cannot see the origin of. Compiled out on the `python` build.
    #[cfg(not(feature = "python"))]
    if let Some(message) = crate::stage0::no_python_support(&config, &manifest, learn) {
        fail(&emitter, dev.as_ref(), &message);
    }
    let (routes, egress) = routes::route_table(
        &manifest,
        &layout,
        dev.as_ref(),
        learn,
        config.node_entryless,
    );
    // `view-crates-architecture` §4.4 D1: the view child's identity and its
    // filter are decided **here**, where the boot mode exists, and travel into
    // the view crate as values. Nothing downstream could decide them: a child
    // runs after the `execve` barrier, where every `BLASTIT_*` is gone, and a
    // child-side choice would be forgeable. [`view_child_plans`] is that
    // decision, and its unit cases are the pin the design asks for.
    let plans = view_child_plans(&routes, &egress, dev.as_ref(), config.seccomp);
    // Design §1.2.1 item 6: before TCP bind, the forks or any load, the pinned
    // pair is re-`fstat`ed against the record and `FD_CLOEXEC` is put back.
    // Both the initial handoff (`--py-*`) and a replacement image's
    // `Adoption.py_fds` arrive here.
    let py_fds = {
        #[cfg(feature = "python")]
        {
            match adopt_py_fds(
                &config,
                adopted.as_ref(),
                options.py_lib_fd,
                options.py_shim_fd,
            ) {
                Ok(pair) => pair,
                Err(message) => fail(&emitter, dev.as_ref(), &message),
            }
        }
        #[cfg(not(feature = "python"))]
        {
            let _ = (&config, &adopted);
            None
        }
    };
    // The universal binary starts no interpreter, so the forks below (`http`,
    // the scheduler) and the PHP probe carry no CPython protocol; the per-view
    // forks after `load::embed` take their hooks from the runtime it loaded
    // (`supervise`). There is no second installation whose stage 1 runs inside
    // CPython already.
    let hooks = None;
    // `#[cfg(feature = "php")]`: a build without the feature has no `php`
    // vector and no PHP route can exist (`stage0::no_python_support`'s twin
    // gate refuses one). The shadow keeps `routes` immutable in a build that
    // never patches it, so the feature-less build has no `unused_mut` warning
    // (`-D warnings` in `make rs-no-default`) and needs no `#[allow]`.
    #[cfg(feature = "php")]
    let mut routes = routes;
    // A replacement image owns no listener of its own, so a route the new manifest just added
    // needs its private directory created here: stage 0 made the ones the first boot knew about,
    // and `:8080` is `http`'s. It is made before any probe below enters a route's directory: a
    // PHP probe that chdirs into a route the cycle added would otherwise find none (#643).
    if adopted.is_some()
        && let Some(dev) = dev.as_ref()
    {
        dev_boot::view_dirs(&emitter, dev, routes.len());
    }
    #[cfg(feature = "php")]
    let pins = php::bind_php(
        &emitter,
        &config,
        &manifest,
        &mut routes,
        &plans,
        dev.as_ref(),
    );
    #[cfg(feature = "php")]
    php::probe_php(&emitter, &config, dev.as_ref(), &pins, probe_timeout, hooks);
    // `ADR-0018` §4: pin `node`, the shim, the bootstrap and the entry before any
    // Node view can be forked. A refusal is one sentence, before the listener binds.
    #[cfg(feature = "node")]
    let node = match crate::node_view::bind(&config, &manifest, routes.len(), &plans, dev.as_ref())
    {
        Ok(node) => node,
        Err(refusal) => fail_refused(&emitter, dev.as_ref(), &refusal.message, refusal.os_error),
    };
    // `ADR-0018` point 5: one contained view proves the entry reaches `READY`
    // (it exports `handler` or `default`) before the listener binds.
    #[cfg(feature = "node")]
    if let Some(node) = node.as_ref()
        && let Err(message) = node.probe_boot_watched(
            &emitter,
            crate::node_view::BootProbe {
                config: &config,
                routes: &routes,
                egress: &egress,
                plans: &plans,
                limits,
                dev: dev.as_ref(),
                limit: probe_timeout,
            },
        )
    {
        fail(&emitter, dev.as_ref(), &message);
    }
    let table = if dev.is_some() && learn {
        match learn_routing_table(&manifest) {
            Ok(table) => table,
            Err(errors) => fail(&emitter, dev.as_ref(), &errors),
        }
    } else {
        match RoutingTable::new(&manifest) {
            Ok(table) => table,
            Err(errors) => fail(&emitter, dev.as_ref(), &errors.to_string()),
        }
    };

    // `blastit dev` binds the address the operator asked for; production binds
    // every interface and is protected by the deployment around it (`R22`).
    // A reload's replacement image binds nothing: `http` already owns `:8080`
    // and adopted connections keep their byte stream (§4.6 step 7).
    let listener = match &adopted {
        Some(_) => None,
        None => {
            let bind = match &dev {
                Some(dev) => SocketAddr::from((dev.host(), config.port)),
                None => SocketAddr::from(([0, 0, 0, 0], config.port)),
            };
            match bind_tcp(bind, config.backlog) {
                Ok(listener) => Some(listener),
                Err(err) => fail_refused(
                    &emitter,
                    dev.as_ref(),
                    &format!("binding {bind}: {err}"),
                    err.raw_os_error(),
                ),
            }
        }
    };

    // Channels (§3): ctl.chan is this image's own in both halves; `http.chan`
    // and the component pipes are created only by the half that forks `http`.
    let (ctl_end, sched_ctl_end) = pair_ok(&emitter, dev.as_ref(), "ctl.chan");
    let (sched_out_read, sched_out_write) = pipe_ok(&emitter, dev.as_ref(), "scheduler stdout");
    let (sched_err_read, sched_err_write) = pipe_ok(&emitter, dev.as_ref(), "scheduler stderr");
    let (sched_ev_read, sched_ev_write) = pipe_ok(&emitter, dev.as_ref(), "scheduler events");

    // The signals init supervises on have to be blocked before the children
    // exist, so every child inherits the mask and can put it back (§3).
    let signals = match SignalFd::new(&[Signal::CHILD, Signal::TERM, Signal::INT, Signal::HUP]) {
        Ok(signals) => signals,
        Err(err) => fail(&emitter, dev.as_ref(), &format!("signalfd: {err}")),
    };
    let mask = signals.previous_mask();

    let sched_cfg = scheduler_config(&config, &manifest, limits, memory, learn);
    // `blastit dev` with a Node view: its first answer may take the whole load limit
    // (`node_view::dev_patience`). Production and a Node-less boot keep the timeout.
    #[cfg(feature = "node")]
    let sched_cfg = if dev.is_some() && node.is_some() {
        crate::node_view::dev_patience(sched_cfg, probe_timeout)
    } else {
        sched_cfg
    };

    // Production drops each component to its layout uid before it serves;
    // `dev` runs every role as the caller, so there is nobody to drop to and
    // `setresuid`/`setgroups` are never called (`R21`).
    let drop_scheduler = if dev.is_some() {
        None
    } else {
        Some(layout.scheduler())
    };

    let launch = Launch {
        emitter: &emitter,
        dev: dev.as_ref(),
        config: &config,
        layout: &layout,
        limits,
        mask,
        hooks,
    };
    let mut components: BTreeMap<i32, (Component, ComponentPipes)> = BTreeMap::new();
    // The scheduler's end of `http.chan`: created here, or adopted. A dev boot
    // with reload on **keeps** it after the fork, so `http`'s peer never sees
    // end-of-file when the cycle stops the scheduler (§4.6 step 5).
    let sched_http_end: OwnedFd = match &adopted {
        Some(adoption) => adopted_http(adoption, &mut components),
        None => {
            let listener = match &listener {
                Some(listener) => listener,
                None => fail(&emitter, dev.as_ref(), "http: no listener to bind"),
            };
            fork_http_child(launch, listener, &mut components)
        }
    };
    drop(listener);

    let sched_pid = match fork_scheduler(SchedulerFork {
        child: ChildIo {
            stdout: Some(sched_out_write),
            stderr: Some(sched_err_write),
            keep: vec![
                sched_http_end.as_raw_fd(),
                sched_ctl_end.as_raw_fd(),
                sched_ev_write.as_raw_fd(),
            ],
            limits: component_limits(&config),
            working_dir: None,
        },
        fds: SchedulerFds {
            chan: sched_http_end.as_raw_fd(),
            ctl: sched_ctl_end.as_raw_fd(),
            events: sched_ev_write.as_raw_fd(),
        },
        cfg: sched_cfg,
        routes: routes.clone(),
        table,
        limits,
        uid: drop_scheduler,
        mask,
        seccomp: config.seccomp,
        hooks,
    }) {
        Ok(pid) => pid,
        Err(err) => fail(
            &emitter,
            dev.as_ref(),
            &format!("forking the scheduler: {err}"),
        ),
    };
    drop(sched_ctl_end);
    drop(sched_ev_write);

    components.insert(
        sched_pid.as_raw(),
        (
            Component::Scheduler,
            ComponentPipes {
                events: sched_ev_read,
                stdout: sched_out_read,
                stderr: sched_err_read,
            },
        ),
    );
    if adopted.is_none() {
        handed_dbproxy(
            options.dbproxy_pid,
            options.dbproxy_events_fd,
            options.dbproxy_stdout_fd,
            options.dbproxy_stderr_fd,
            &mut components,
        );
    }
    // A dev boot with reload on keeps the scheduler's end of `http.chan` for
    // the cycle; every other boot closes it right after the fork, as before.
    let reload_chan = match adopted.is_some() || (dev.is_some() && options.dev_reload) {
        true => Some(sched_http_end),
        false => {
            drop(sched_http_end);
            None
        }
    };

    // `dev --learn`: drain dbproxy's observation pipe and attribute statements
    // to the route whose private socket served them (`R26`, `R27`). A reload
    // image adopts the descriptors the document names; the cycle never runs
    // under `--learn`, so this is the first image's path in practice.
    let learn_fds = match &adopted {
        Some(adoption) => adoption.learn,
        None => options.dev_obs_fd.map(|obs| (obs, options.dev_ctl_fd)),
    };
    let learn = dev_boot::attach_learn(&emitter, dev.as_ref(), learn_fds);

    // What a reload cycle re-execs with (§4.6 step 6). Every other boot carries
    // `None` and can never cycle: production, `check` and `--no-reload`. A build
    // without an interpreter cycles the same way (`serve_without_interpreter`
    // hands this value on unchanged).
    let reload_source = match (dev.as_ref(), options.dev_reload) {
        (Some(dev), true) => {
            match stage1_program(restart.as_deref())
                .and_then(|program| dev_root_from_cmdline().map(|dev_root| (program, dev_root)))
            {
                Ok((program, dev_root)) => Some(crate::supervise::ReloadSource {
                    config: config_bytes,
                    program,
                    dev_root,
                    dev_host: dev.host().to_string(),
                    load_limit: probe_timeout,
                }),
                Err(message) => fail(&emitter, Some(dev), &message),
            }
        }
        _ => None,
    };

    // Everything from here on needs an interpreter, and the forks above were the
    // last thing that had to happen while init is single-threaded (§2.1).
    let serving = Serving {
        config,
        limits,
        routes,
        #[cfg(feature = "php")]
        php: pins.bindings,
        #[cfg(feature = "node")]
        node,
        declared_routes,
        egress,
        plans,
        memory,
        ctl: ctl_end,
        signals,
        mask,
        components,
        py_fds,
        dev,
        learn,
        dev_reload: options.dev_reload,
        chan: reload_chan,
        policy: match (adopted.as_ref(), options.dev_policy_fd) {
            (Some(adoption), _) => adoption
                .policy
                .map(|fd| unsafe { OwnedFd::from_raw_fd(fd) }),
            (None, Some(fd)) => Some(unsafe { OwnedFd::from_raw_fd(fd) }),
            (None, None) => None,
        },
        learn_fds,
        reload_source,
        // §4.8: the `(route, proxy)` pairs *this image's* manifest declares, so
        // a save that adds or removes a store is one warning naming the restart
        // instead of a silent refusal. A replacement image boots with the new
        // manifest, which is exactly why a change is warned on the save that
        // makes it (the first image) and not again on every later save.
        load_limit: probe_timeout,
        boot_pairs: crate::supervise::policy_pairs(&manifest)
            .into_iter()
            .collect(),
        announce: adopted.is_none(),
        reload_since: options.dev_reload_since.and_then(|nanos| {
            u64::try_from(nanos)
                .ok()
                .map(|nanos| std::time::UNIX_EPOCH + std::time::Duration::from_nanos(nanos))
        }),
    };
    // Everything from here on needs an interpreter for a WSGI view, and the
    // forks above were the last thing that had to happen while init was
    // single-threaded (§2.1). A build with no interpreter supervises exactly
    // the roles it forked: the boot gate refused every route that would need a
    // view, so the scheduler asks for none.
    #[cfg(feature = "python")]
    serve(&emitter, serving);
    #[cfg(not(feature = "python"))]
    serve_without_interpreter(&emitter, serving)
}
