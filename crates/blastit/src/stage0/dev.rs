use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStringExt;
use std::path::Path;

use blastit_events::{
    Component, Event, EventKind, Level, Lifecycle, ManifestWarning as WarningEvent, Stream,
};
use blastit_manifest::Manifest;
use blastit_sys::pipe;

use crate::cli::DevOptions;
use crate::config::{Config, Overrides};
use crate::dev_learn::{DevRoot, PRIVILEGE};
use crate::host::Host;
use crate::logs::{Colour, Emitter, output_event};
use crate::mem_usage;
// The `entrypoint php` discovery gate: a stage-0 dependency that
// names no SAPI type and no `dlopen`, so `init` can answer "can this host embed
// PHP?" without loading anything (`ADR-0010` §3, design §4.4 D5).
#[cfg(feature = "php")]
use blastit_view_php::discovery::{PhpBoot, PhpShimScope};

#[cfg(feature = "python")]
use self::abort::dev_refuse;
use self::abort::{dev_fail, fail_dev_root};
use self::exec::{DevExec, exec_stage1_dev, fork_dbproxy_dev};
use self::sockets::{dev_policy_channel, dev_view_sockets};
use super::gates::{
    app_rule, declared_vite_refusal, emit_runtime, entryless_vite, static_root_permission,
    vite_refusal, vite_version_refusal,
};
#[cfg(not(feature = "php"))]
use super::no_php_support;
#[cfg(not(feature = "python"))]
use super::no_python_support;
#[cfg(feature = "php")]
use super::php_boot_gate;
use super::{BootStep, NodeScope, boot_step, learn_badge, node_refusal};

mod abort;
mod exec;
mod sockets;

/// Shared stage-0 context of one `blastit dev` boot, once its [`DevRoot`]
/// exists (`R20`).
pub(super) struct DevBoot<'a> {
    pub(super) config: &'a Config,
    pub(super) host: &'a Host,
    pub(super) root: &'a DevRoot,
}

/// The sentence a `blastit dev` boot above `BLASTIT_MEM_HIGH_WATERMARK` fails
/// with, or `None` when a view process can start (§8 Sizing).
///
/// The reading is taken once, at boot, and is the one the scheduler will take:
/// [`mem_usage::read`] leaves out the page cache and slab the kernel reclaims
/// on demand, so a machine with a warm filesystem cache is not mistaken for a
/// machine without memory. The scheduler retires one idle view for memory
/// pressure and refuses to *spawn* one while aggregate usage is above the
/// watermark; with no view yet there is nothing to evict, so a boot here would
/// serve nothing and say nothing — every request would wait out
/// `BLASTIT_QUEUE_TIMEOUT` and answer `503`. A reading that cannot be taken is
/// not pressure, exactly as in the scheduler (§9.2 #10).
pub(super) fn memory_reading() -> Option<mem_usage::Usage> {
    mem_usage::read(Path::new("/"))
}

/// [`memory_reading`]'s refusal, over the same reading the advisory uses.
pub(super) fn memory_refusal(usage: &mem_usage::Usage, config: &Config) -> Option<String> {
    mem_usage::boot_refusal(usage, config.mem_high_watermark_percent)
}

/// Runs `blastit dev`: the unprivileged single-uid simulation (`R19..R22`).
///
/// It is the same boot shape as [`run`] with three differences, all of them the
/// ones `ADR-0001` names. There is no capability detection and no `setresuid`:
/// every role runs as [`crate::dev_learn::euid`]. The runtime root is ephemeral
/// and `0700`, with one directory per route instead of one per view uid. And the
/// `execve` barrier's environment is the app environment itself — the only one
/// a single-uid simulation has — from which every `[proxy.*]` secret input,
/// every `BLASTIT_*` variable and every `BLASTIT_ENV_STRIP` name is already
/// gone.
///
/// `--learn` additionally hands dbproxy an observation pipe and an attribution
/// socket, and hands both to stage 1, which drains them and writes the manifest
/// on a clean `SIGTERM` (`R29`).
///
/// `colour` is the decision the command line made once (`A-4`). `overrides` is what
/// `-q`/`-v` asked for (`cli-ux.md` §4.5).
pub fn run_dev(host: &Host, options: &DevOptions, colour: Colour, overrides: Overrides) -> ! {
    // `S3`: a non-loopback bind has no authentication at all, so it needs the
    // second acknowledgement and says so before anything is written to stdout.
    if !crate::dev_learn::is_loopback(&options.host) && !crate::dev_learn::expose_requested() {
        eprintln!(
            "blastit dev: {}",
            crate::dev_learn::exposure_error(&options.host)
        );
        crate::coverage::flush();
        // SAFETY: nothing of blastit's is running yet; `_exit` runs no handler.
        unsafe { libc::_exit(1) }
    }
    let exposed = !crate::dev_learn::is_loopback(&options.host);

    // `R2`, `R10`: `pretty` by default and `BLASTIT_PRESET` never read.
    let mut config = match Config::for_dev(overrides) {
        Ok(config) => config,
        Err(err) => dev_fail(&err.to_string()),
    };
    config.port = options.port;
    if std::env::var_os("SERVER_PORT").is_none() {
        config.server_port = options.port;
    }
    // The privilege field is `root`/`capabilities` in the document; a dev boot
    // is neither, and stage 0 says `unprivileged-dev` in its own event below.
    config.privilege = None;
    let emitter = Emitter::stdout(config.log_format, config.log_level, colour);
    // Every fatal path before the banner writes here, on descriptor 2: a
    // startup error has to leave stdout empty (§1.1).
    let startup = Emitter::new(2, config.log_format, config.log_level, colour.stderr);

    // §8 Sizing: above `BLASTIT_MEM_HIGH_WATERMARK` the scheduler will not start
    // a view process, so a boot that ignores the reading serves nothing and says
    // nothing — every request waits out `BLASTIT_QUEUE_TIMEOUT` and answers
    // `503`. Refuse at boot instead, naming the setting and the reading (§1.1,
    // `docs/troubleshooting.md`). It is one reading for both the refusal and the
    // advisory below, so the two cannot disagree.
    let memory = memory_reading();
    if let Some(message) = memory
        .as_ref()
        .and_then(|usage| memory_refusal(usage, &config))
    {
        dev_fail(&message);
    }

    // The same order as `run`: the missing file first, the missing `app`
    // second (`docs/troubleshooting.md`), with §15.1's one sentence on
    // descriptor 2 — `dev` writes no startup error to stdout.
    let source = match crate::config::read_manifest(&config.manifest) {
        Ok(source) => source,
        Err(error) => dev_fail(&error.sentence(&config.manifest)),
    };
    let (manifest, warnings) = match Manifest::parse_blastfile(&source, config.uid_base) {
        Ok(parsed) => parsed,
        Err(errors) => dev_fail(&format!("{errors}")),
    };
    // `#520`: a Vite project's views with no entry are served by Vite; set before the gates
    // below, which the flag exempts (no interpreter, no app, no entry).
    config.node_entryless = entryless_vite(&config, &manifest);
    // `#543`: a Blastfile's own `entrypoint vite` is refused by what keeps its Vite root from
    // serving, in Vite's terms, before any sentence about Python or WSGI can answer for it.
    if let Some(message) = declared_vite_refusal(&config, &manifest, cfg!(feature = "node")) {
        dev_fail(&message);
    }
    // `#520` follow-up: a Vite project that this build cannot serve, or has no entry for, is
    // named as such, before any sentence about Python, `BLASTIT_APP` or WSGI can answer for it.
    if let Some(message) = vite_refusal(&config, &manifest, cfg!(feature = "node")) {
        dev_fail(&message);
    }
    // `#656`: a Vite outside the supported majors is refused here, at startup and before `ready`,
    // not on the first request the view would answer with `502`.
    if let Some(message) = vite_version_refusal(&config, &manifest) {
        dev_fail(&message);
    }
    // `R13`: a site whose mounts answer every request needs no `app`; anything
    // else still names the setting, and a `BLASTIT_APP`
    // that could never run is refused rather than ignored.
    //
    // Before it: `ADR-0009` §5's capability gate, so a python-less build says
    // "install the Python package: uv add blastit" (or "add a [route.static]
    // block") instead of sending the operator to a `BLASTIT_APP` that cannot
    // work there.
    #[cfg(not(feature = "python"))]
    if let Some(message) = no_python_support(&config, &manifest, options.learn) {
        dev_fail(&message);
    }
    // Same order as `run`: (1) the `workers` budget, (2) the `libphp`/shim
    // discovery. `dev` may also look in `BLASTIT_PHP_SHIM_DIR` and the
    // `target/php-sapi` directory `make php-sapi` writes (`R8`), which is the
    // only difference, and a host without a usable library is refused here
    // exactly as in a deployment (`ADR-0010` §1: one backend, no fallback).
    // Nothing has been forked or bound yet.
    #[cfg(not(feature = "php"))]
    if let Some(message) = no_php_support(&manifest) {
        dev_fail(&message);
    }
    #[cfg(feature = "php")]
    match php_boot_gate(&config, &manifest, PhpShimScope::Development) {
        PhpBoot::Absent => {}
        PhpBoot::Refused(message) => dev_fail(&message),
        PhpBoot::Proceed(runtime) => {
            // The line naming what was resolved is the probe's
            // (`blastit_view_php::probe_bindings`): only the process that ran
            // `php_module_startup` can say which `php.ini` the workers read, and
            // it says so once the boot is known-good. A pre-banner lane would
            // have to keep that sentence on descriptor 2 and still could not
            // name the ini.
            //
            // Stage 1 re-opens these and every PHP worker is forked from the
            // binding built there (`ADR-0010` §3).
            config.php = Some(runtime);
        }
    }
    // `ADR-0018` §4: the Node binary, the same gate production runs, minus the
    // prebuilt-entry check (`dev` will build the entry with Vite, not refuse it).
    let node_gate = match node_refusal(&config, &manifest, NodeScope::Development) {
        Ok(gate) => gate,
        Err(message) => dev_fail(&message),
    };
    config.node_handoff = node_gate.handoff;
    if !config.node_entryless
        && let Err(message) = app_rule(&config, &manifest)
    {
        dev_fail(&message);
    }
    // `R13` steps 4–5: the root has to exist, be listable, and be readable by
    // the uid that answers, which in `dev` is the caller (`R19`).
    if let Err(errors) = manifest.check_static_roots(&config.manifest_dir) {
        dev_fail(&format!("{}: {errors}", config.manifest.display()));
    }
    if let Some(message) =
        static_root_permission(&manifest, &config.manifest_dir, crate::dev_learn::euid())
    {
        dev_fail(&message);
    }
    boot_step(&emitter, BootStep::ManifestChecked);
    let prepared = match blastit_env::build_from_process(&manifest, config.env_strip.as_deref()) {
        Ok(prepared) => prepared,
        Err(errors) => dev_fail(&format!("{errors}")),
    };
    config.proxy_outputs = prepared
        .outputs()
        .iter()
        .map(|(name, names)| (name.as_str().to_string(), names.clone()))
        .collect();
    config.app_env = prepared.app_env().clone();
    config.sys_path = host.sys_path().to_vec();
    // Design §2.1/§2.4: a `dev` Python boot resolves its
    // interpreter, `libpython` and shim the same way a deployment does, but may
    // honour `$VIRTUAL_ENV`, `PATH` and `BLASTIT_PY_SHIM_DIR`. A PHP-only or
    // static-only boot returns before any search.
    #[cfg(feature = "python")]
    let python =
        match super::project_python::boot(&config, &manifest, super::project_python::Boot::Dev) {
            Ok(python) => python,
            Err(message) => dev_refuse(&message),
        };
    #[cfg(feature = "python")]
    if let Some(python) = &python {
        config.python = Some(python.handoff.clone());
        for entry in python.handoff.sys_path.iter().rev() {
            if !config.sys_path.iter().any(|known| known == entry) {
                config.sys_path.insert(0, entry.clone());
            }
        }
    }
    config.cwd = std::env::current_dir()
        .ok()
        .map(|dir| dir.into_os_string().into_vec());

    // Under `--learn`, slot `0` (`views/0`) is the dedicated unrouted-request
    // fallback view (`LEARN_FALLBACK_ROUTE`), and declared routes sit at
    // `1..=N` so no declared route ever shares a socket with the fallback view.
    let view_slots = manifest.routes().len() + usize::from(options.learn);
    let root = match DevRoot::create(&options.random_source, view_slots) {
        Ok(root) => root,
        Err(err) => dev_fail(&format!("runtime root: {err}")),
    };
    if let Err(err) = root.create_view_dirs(view_slots) {
        fail_dev_root(&root, &format!("runtime root: {err}"));
    }
    let boot = DevBoot {
        config: &config,
        host,
        root: &root,
    };

    // `R20`: one listener per (route, proxy) the route may use — every declared
    // `postgresql` proxy under `--learn`, so one pass can observe them all.
    let listeners = match dev_view_sockets(&root, &manifest, &prepared, options.learn) {
        Ok(listeners) => listeners,
        Err(message) => fail_dev_root(&root, &message),
    };
    boot_step(&emitter, BootStep::SocketsBound);

    // `--learn`: dbproxy writes observations to `obs_write` (attributing each
    // statement directly from its per-route `ListenerSpec.route`) and stage 1
    // drains `obs_read`.
    let learn = if options.learn {
        let (obs_read, obs_write) = match pipe() {
            Ok(pair) => pair,
            Err(err) => fail_dev_root(&root, &format!("dev obs pipe: {err}")),
        };
        Some((obs_read, obs_write))
    } else {
        None
    };

    // The dev policy channel (§4.6 step 2): one socketpair, stage
    // 1's end carried across the `execve` as `--dev-policy-fd` and dbproxy's end
    // in its configuration document. `--no-reload` creates neither end, exactly
    // like the watcher, the marks and the report sockets.
    let policy = if options.no_reload {
        None
    } else {
        Some(dev_policy_channel(&startup, &root))
    };

    let dbproxy = fork_dbproxy_dev(
        &startup,
        &boot,
        &prepared,
        listeners,
        learn.as_ref().map(|(_, obs)| obs.as_raw_fd()),
        policy.as_ref().map(|(_, dbproxy)| dbproxy.as_raw_fd()),
    );
    boot_step(&emitter, BootStep::DbproxyForked);
    // dbproxy has its own copy of its end now; the parent must not keep one, or
    // the channel would stay open after dbproxy exits.
    let policy = match policy {
        Some((stage1, dbproxy)) => {
            drop(dbproxy);
            Some(stage1)
        }
        None => None,
    };

    // The parent keeps the read end only.
    let learn = match learn {
        Some((obs_read, obs_write)) => {
            drop(obs_write);
            Some(obs_read)
        }
        None => None,
    };

    // Only now that the boot is known-good does anything reach stdout: the
    // banner, the boot event and the exposure warning (§1.2, §1.1). The banner is
    // information, so `-q` (and any level above `info`) leaves it out. Then the
    // `--learn` badge is a `warn` row, so a run that hid the banner still says so.
    if emitter.is_pretty() && emitter.shows(Level::Info) {
        print!(
            "{}",
            crate::dev_learn::banner(
                &options.host,
                config.port,
                &manifest,
                exposed,
                options.learn
            )
        );
    } else if emitter.is_pretty() && options.learn {
        learn_badge(&emitter);
    }
    emitter.emit(&Event::now(
        Component::Init,
        EventKind::Boot(
            Lifecycle::default()
                .with_stage("stage0")
                .with_seccomp(config.seccomp)
                .with_privilege(PRIVILEGE),
        ),
    ));
    for warning in &warnings {
        emitter.emit(&Event::now(
            Component::Init,
            EventKind::ManifestWarning(WarningEvent::new(warning.to_string())),
        ));
    }
    // `R7`: a pinned file another uid could write is accepted here and said so
    // once, in the same warning channel; production refuses it.
    if let Some(advisory) = node_gate.advisory {
        emitter.emit(
            &output_event(Component::Init, None, Stream::Stderr, &advisory).with_level(Level::Warn),
        );
    }
    // §8.1: one `runtime` line saying what this boot will run, now that the boot
    // is known-good (the banner and `boot` are already on stdout). PHP's line
    // comes from the probe below the fork; the other two are decided here.
    #[cfg(feature = "python")]
    let runtime_line = python
        .as_ref()
        .map(super::project_python::PythonBoot::runtime);
    #[cfg(not(feature = "python"))]
    let runtime_line = None;
    emit_runtime(&emitter, &config, runtime_line);
    // A boot above the documented default is the operator's call once they
    // raised the knob, and it is also the state in which a view's first spawn
    // may have to wait for memory: say so once, with the reading and the cache
    // the reading left out (§1.1).
    if let Some(message) = memory
        .as_ref()
        .and_then(|usage| mem_usage::advisory(usage, config.mem_high_watermark_percent))
    {
        emitter.emit(
            &output_event(Component::Init, None, Stream::Stderr, &message).with_level(Level::Warn),
        );
    }
    if exposed {
        // Names the address, the port and the uid, and no event ever carries a
        // `port` *field* (§1.2, `R22`, `ARCHITECTURE.md` §8.1).
        emitter.emit(
            &output_event(
                Component::Init,
                None,
                Stream::Stderr,
                &format!(
                    "blastit dev is EXPOSED on {}:{} as uid {}: there is no authentication, \
                     so anyone who reaches it drives every route ({})",
                    options.host,
                    config.port,
                    crate::dev_learn::euid(),
                    crate::dev_learn::EXPOSE_VARIABLE
                ),
            )
            .with_level(Level::Warn),
        );
    }

    boot_step(&emitter, BootStep::Stage1Exec);
    exec_stage1_dev(DevExec {
        boot: &boot,
        host_addr: options.host,
        app_env: prepared.app_env(),
        dbproxy,
        learn,
        policy,
        no_reload: options.no_reload,
    })
}
