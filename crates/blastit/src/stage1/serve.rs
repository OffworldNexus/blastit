#![cfg_attr(not(feature = "python"), allow(unused_imports))]

#[cfg(feature = "python")]
use blastit_events::ManifestWarning;
use blastit_events::{Component, Event, EventKind};
use blastit_manifest::{Manifest, RoutingTable};

#[cfg(any(feature = "php", feature = "python"))]
use crate::dev_reload::Class;
use crate::dev_reload::{MarkOutcome, Reload, Unavailable};
use crate::logs::Emitter;
use crate::supervise::{Parts, Supervisor};

use super::boot::Serving;
#[cfg(feature = "python")]
use super::boot::first_boot;
#[cfg(feature = "python")]
use super::load::{self, Inputs, LoadRefusal, Loaded};
#[cfg(feature = "python")]
use super::load_watch::LoadWatch;
use super::{emit_ready, fail};
#[cfg(feature = "python")]
use blastit_sys::Pid;

/// What the post-preload marking pass owes the boot line (§4.7, `T32`).
///
/// `reload` is a claim, and only a pass that actually marked may make it: a
/// watcher that latched `ENOSPC`/the cap already emitted the ladder's one
/// warning, and one that latched dead must emit nothing at all.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum BootLine {
    /// One `reload` event, with the marks the pass placed.
    Announce(usize),
    /// No line: the boot already owed its one warning.
    Silent,
    /// The ladder's one `dev.reload.unavailable`, then no line.
    Unavailable(Unavailable),
    /// A watcher that latched dead: the ladder's one warning, no line, and the
    /// `Reload` is dropped (`reload = None`).
    Stopped(Unavailable),
}

/// Turns one marking outcome into what the boot does about the boot line.
pub(super) fn after_preload_marks(
    outcome: MarkOutcome,
    marking_stopped: bool,
    dirs: usize,
) -> BootLine {
    match outcome {
        MarkOutcome::Marked if !marking_stopped => BootLine::Announce(dirs),
        MarkOutcome::Marked => BootLine::Silent,
        MarkOutcome::Exhausted(why) => BootLine::Unavailable(why),
        MarkOutcome::Dead(why) => BootLine::Stopped(why),
    }
}

/// Boots the one live-reload watcher of a `dev` boot with reload on, seeds the
/// paths only the boot knows, and settles it (`ADR-0014` §4.1).
///
/// `between` runs while the watcher exists and **before** the marking pass: the
/// WSGI boot's `preload` lives there, so the files it opens are reported and
/// marked, and whatever it returns comes back beside the watcher. The
/// `php`-only boot passes a no-op — its workers report their own files — so
/// both boot paths share one construction, one seeding pass, one marking pass
/// and one `reconcile`.
///
/// Returns `None` — and the ladder's one `dev.reload.unavailable` — exactly as
/// [`crate::supervise::boot_reload`] does. A production boot, `check` and a
/// `--no-reload` boot pass straight through with `None`: reload is a `dev`-only
/// path, and "off" means no watcher group, no mark, no report socket and no
/// audit hook at all (§1, `R1`).
pub(super) fn boot_and_seed_reload<T>(
    emitter: &Emitter,
    serving: &Serving,
    between: impl FnOnce(Option<&mut Reload>) -> T,
) -> (Option<Reload>, T) {
    let mut reload = match serving.dev.is_some() && serving.dev_reload {
        true => crate::supervise::boot_reload(&serving.config, emitter),
        false => None,
    };
    // A view reports its files in its first batch, and that batch is
    // what marks them — so a front controller edited **before** the first
    // request was not watched at all. Every PHP slot's entry and root are seeded
    // here, before the marking pass below, so a save at any point after boot is
    // caught.
    #[cfg(feature = "php")]
    if let Some(active) = reload.as_mut() {
        let tracked: Vec<std::path::PathBuf> = serving
            .php
            .iter()
            .flatten()
            .flat_map(|binding| [binding.entry.clone(), binding.document_root.clone()])
            .collect();
        active
            .policy()
            .track_boot_files(&tracked, Class::Loaded, false);
    }
    // #679: a Node entry that cannot load on its first boot is never reported as loaded, so the
    // watcher holds the file from the boot, as it holds a PHP entry: the save that fixes it is seen.
    #[cfg(feature = "node")]
    if let Some(active) = reload.as_mut()
        && let Some(entry) = serving
            .node
            .as_ref()
            .and_then(crate::node_view::NodeBoot::entry_file)
    {
        active
            .policy()
            .track_boot_files(&[entry], crate::dev_reload::Class::Loaded, false);
    }
    let kept = between(reload.as_mut());
    settle_reload(&mut reload, serving, emitter);
    (reload, kept)
}

/// Boot order step 5 and §4.6 step 7: the marking pass, the one boot line, the
/// lost-save `reconcile`, and the drop of a watcher that latched dead.
///
/// `reload: on` is a claim that marking succeeded: a policy that latched
/// `ENOSPC`/the cap in `boot` already emitted its one warning, and printing the
/// line over it would be the lie the ladder exists to prevent (§4.7, `T32`).
/// The replacement half of a reload repeats neither the line nor `ready`: both
/// were the first image's, and claiming a boot that did not happen is exactly
/// what the observable contract must not do (§4.6 step 7).
fn settle_reload(reload: &mut Option<Reload>, serving: &Serving, emitter: &Emitter) {
    let Some(active) = reload.as_mut() else {
        return;
    };
    let outcome = active.sync_marks();
    let stopped = active.marking_stopped();
    let dirs = active.marked_dirs();
    match after_preload_marks(outcome, stopped, dirs) {
        BootLine::Announce(dirs) if serving.announce => {
            crate::supervise::announce_reload(emitter, dirs);
        }
        BootLine::Announce(_) | BootLine::Silent => {}
        BootLine::Unavailable(why) => crate::supervise::reload_unavailable(emitter, &why),
        BootLine::Stopped(why) => {
            crate::supervise::reload_stopped(emitter, &why);
            *reload = None;
        }
    }
    // §4.6 step 7: one `stat` per union path, once, so a save that landed while
    // no watcher existed is not lost. Never re-armed by a future mtime.
    if let Some(since) = serving.reload_since
        && let Some(active) = reload.as_mut()
    {
        let now = active.now();
        active.policy().reconcile(since, now);
    }
}

/// The project root: the directory the dev server runs in, made absolute (#544).
#[cfg(feature = "python")]
fn project_root(config: &crate::config::Config) -> Option<std::path::PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let root = config.cwd.clone()?;
    std::path::absolute(std::path::PathBuf::from(std::ffi::OsString::from_vec(root))).ok()
}

/// A dotted module name as a relative path, when every segment is a plain identifier
/// (`[A-Za-z0-9_]`). Any other name is no module file of the project, so it is skipped.
#[cfg(feature = "python")]
fn dotted_path(module: &str) -> Option<std::path::PathBuf> {
    let segments: Vec<&str> = module.split('.').collect();
    let plain = segments.iter().all(|segment| {
        !segment.is_empty()
            && segment
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    });
    plain.then(|| segments.into_iter().collect())
}

/// The files of the application's own modules under the project root (#544): the `app`
/// module and each `preload` module, as `<dotted/path>.py` and as its package's
/// `__init__.py`. A path that is not a file is skipped by the policy, so a module with no
/// file of its own costs nothing.
#[cfg(feature = "python")]
fn module_files(config: &crate::config::Config) -> Vec<std::path::PathBuf> {
    let Some(root) = project_root(config) else {
        return Vec::new();
    };
    let app = config
        .app
        .as_deref()
        .and_then(|spec| spec.split_once(':'))
        .map(|(module, _)| module);
    app.into_iter()
        .chain(config.preload.iter().map(String::as_str))
        .filter_map(dotted_path)
        .flat_map(|path| {
            [
                root.join(&path).with_extension("py"),
                root.join(&path).join("__init__.py"),
            ]
        })
        .collect()
}

/// How many `(<file>, line N)` groups of one failure sentence are read (#544). A sentence
/// names the failing file and each file that imported it, so a deep chain is bounded here.
#[cfg(feature = "python")]
const NAMED_FILES_CAP: usize = 8;

/// The `<file>` of every `(<file>, line N)` group of a failure sentence, in order (#544,
/// #675). A group is `(`, a file name, `, line `, one or more digits and `)`; other text
/// is skipped.
#[cfg(feature = "python")]
fn named_files(sentence: &str) -> Vec<&str> {
    let mut files = Vec::new();
    let mut rest = sentence;
    while let Some(at) = rest.find(", line ") {
        let (head, tail) = (&rest[..at], &rest[at + ", line ".len()..]);
        let digits = tail.bytes().take_while(u8::is_ascii_digit).count();
        if let Some((_, file)) = head.rsplit_once(" (")
            && !file.is_empty()
            && digits > 0
            && tail[digits..].starts_with(')')
        {
            files.push(file);
        }
        rest = tail;
    }
    files
}

/// The files a failed import names (#544) that are regular files inside the project root. Each
/// name is resolved against the root and both sides are canonical; a name outside the root, a
/// missing file or a directory is ignored silently.
#[cfg(feature = "python")]
fn named_sources(config: &crate::config::Config, sentence: &str) -> Vec<std::path::PathBuf> {
    let Some(root) = project_root(config).and_then(|root| std::fs::canonicalize(root).ok()) else {
        return Vec::new();
    };
    named_files(sentence)
        .into_iter()
        .take(NAMED_FILES_CAP)
        .filter_map(|file| {
            let path = std::fs::canonicalize(root.join(file)).ok()?;
            (path.starts_with(&root) && path.is_file()).then_some(path)
        })
        .collect()
}

/// Loads the application through the frozen vtable, emits `ready`, and
/// supervises. Never returns.
///
/// Every boot with a Python view pinned its runtime in stage 0; this function
/// `dlopen`s it **after** the `http`/scheduler forks, so no half-initialised
/// interpreter is inherited.
#[cfg(feature = "python")]
pub(super) fn serve(emitter: &Emitter, mut serving: Serving) -> ! {
    // The watcher exists **before** the first import, so the `preload` phase's
    // modules and file opens are watched too (§4.1 boot order), and the marking
    // pass runs once the load has reported what it opened.
    let (reload, loaded) = boot_and_seed_reload(emitter, &serving, |mut reload| {
        // `R13`: an all-static site (and a PHP-only one) has no application to
        // import — stage 0 pinned no interpreter at all (`Config::python` is
        // `None`), so this image loads nothing and forks no WSGI view.
        if serving.config.python.is_none() {
            return Ok::<Option<Loaded>, LoadRefusal>(None);
        }
        // The `preload` phase reports on source `0xffff`; its paths are
        // `pre_fork`, so a change to one takes the reload cycle (§4.4). This
        // socket is also the **gate** for the loaded-file hook: no socket, no
        // hook, no marks (`S3`).
        let preload = match reload.as_deref_mut() {
            Some(reload) => match crate::supervise::open_preload_report(reload) {
                Ok(reporter) => Some(reporter),
                Err(err) => {
                    emitter.emit(&Event::now(
                        Component::Init,
                        EventKind::ManifestWarning(ManifestWarning::new(format!(
                            "live reload: the preload report socket: {err}"
                        ))),
                    ));
                    None
                }
            },
            None => None,
        };
        let report_fd = preload.as_ref().map_or(-1, std::os::fd::AsRawFd::as_raw_fd);
        // The import runs on this thread with the stop signals blocked, so a watchdog
        // thread holds the limit and the stop for as long as it lasts.
        let watch = LoadWatch {
            emitter,
            dev: serving.dev.as_ref(),
            signals: &serving.signals,
            limit: serving.load_limit,
            // Only the first image owns the components it forked. A replacement's are
            // the first image's still, so this watchdog never signals them.
            owned: match serving.announce {
                true => serving
                    .components
                    .keys()
                    .filter_map(|raw| Pid::from_raw(*raw))
                    .collect(),
                false => Vec::new(),
            },
        };
        let inputs = Inputs {
            config: &serving.config,
            routes: serving.declared_routes,
            emitter,
            dev: serving.dev.is_some(),
            report_fd,
            memory: serving.memory,
            announce: serving.announce,
            watch: Some(&watch),
        };
        // The universal binary is the only installation: when stage 0 pinned a
        // runtime, this image `dlopen`s it (`Embed`); otherwise the manifest
        // needs no interpreter at all.
        let result = match &serving.py_fds {
            Some(pair) => load::embed(&inputs, pair).map(Some),
            None => Err(LoadRefusal::Boot(
                "this boot has no pinned Python runtime to serve with (a blastit bug — \
                 report the boot log above)"
                    .to_string(),
            )),
        };
        // The shim adopted the report socket (or nothing did): either way this
        // process must not close a descriptor the shim now writes through.
        if let Some(socket) = preload {
            std::mem::forget(socket);
        }
        // #544/#679: a failed import reports nothing (the shim reports only a good preload), so the
        // app's own module files and the files the failure names are the one way a later save to
        // them is seen. They are pre-fork: the cycle, not the all-views transaction, imports the
        // fixed app again. A `.py` the fix creates is a change too: no report or seed holds it.
        if let Err(LoadRefusal::App(message)) = &result
            && let Some(active) = reload
        {
            let mut files = module_files(&serving.config);
            files.extend(named_sources(&serving.config, message));
            let policy = active.policy();
            policy.track_boot_files(&files, Class::Loaded, true);
            policy.watch_new_python_modules();
        }
        result
    });
    // #679/#544: an app whose import failed on a `dev` boot with reload on is kept, not refused
    // (`first_boot.rs`): no interpreter is served, and the supervisor answers the error page for
    // it until a save that loads (`dispatch.rs`). Every other refusal fails the boot here.
    let loaded: Option<Loaded> = match loaded {
        Ok(loaded) => loaded,
        Err(refusal) => {
            let serves = serving.dev.is_some() && serving.dev_reload;
            let kept = first_boot::python(emitter, serving.dev.as_ref(), serves, refusal);
            first_boot::keep(&mut serving.broken_boot, kept);
            None
        }
    };
    gate_broken_boot(emitter, &mut serving, &reload);
    announce_ready(emitter, &serving);
    // The handle borrows the loader, and the supervisor borrows both: declared
    // in this order so the supervisor drops first. A boot with no pinned
    // runtime (static-only, PHP-only, a kept broken app) has neither.
    let runtime = loaded
        .as_ref()
        .map(|loaded| loaded.python.runtime(loaded.zygote));
    let mut supervisor = Supervisor::new(supervisor_parts(serving, reload, runtime), emitter);
    supervisor.run()
}

/// `ready`, once per run: only the first image (`announce`) emits it. A
/// replacement image after a reload cycle repeats neither `ready` nor the boot
/// line, because claiming a boot that did not happen is what the observable
/// contract must not do (§4.6 step 7). Shared by the WSGI and no-interpreter
/// boots, so both apply the same gate.
pub(super) fn announce_ready(emitter: &Emitter, serving: &Serving) {
    if serving.announce {
        emit_ready(emitter, &serving.config, serving.declared_routes);
    }
}

/// The supervisor's [`Parts`] for one boot, shared by the WSGI path ([`serve`])
/// and the no-interpreter path (`no_interpreter::serve_without_interpreter`), so
/// both hand the supervisor the same adoption fields (§4.6 step 6): a build
/// without `python` cycles a save exactly as a WSGI build does.
///
/// The pinned `(libpython, shim)` descriptors are held only when a `dev` cycle
/// can re-exec from them (§1.2.1 item 6); every other boot drops them here, since
/// the `dlopen` that used them has already finished.
pub(super) fn supervisor_parts<'a>(
    mut serving: Serving,
    reload: Option<Reload>,
    #[cfg(feature = "python")] runtime: Option<crate::py::PyRuntime<'a>>,
) -> Parts<'a> {
    let keep_py_fds = serving.reload_source.is_some();
    let py_fds = serving.py_fds.take().filter(|_| keep_py_fds);
    Parts {
        cfg: serving.config,
        limits: serving.limits,
        routes: serving.routes,
        #[cfg(feature = "php")]
        php: serving.php,
        #[cfg(feature = "node")]
        node: serving.node,
        egress: serving.egress,
        plans: serving.plans,
        #[cfg(feature = "python")]
        runtime,
        #[cfg(not(feature = "python"))]
        _runtime: std::marker::PhantomData,
        py_fds,
        broken_boot: serving.broken_boot,
        ctl: serving.ctl,
        signals: serving.signals,
        mask: serving.mask,
        components: serving.components,
        dev: serving.dev,
        learn: serving.learn,
        reload,
        reload_source: serving.reload_source,
        chan: serving.chan,
        policy: serving.policy,
        learn_fds: serving.learn_fds,
        boot_pairs: serving.boot_pairs,
    }
}

/// The one gate a kept broken app passes, whichever image keeps it (#679, #544), before `ready`
/// is announced. The error page recovers only on a save that a live watcher sees and that the
/// cycle checks, so a kept failure with no watcher or no re-exec source fails the boot here,
/// with its sentence, as it did before #679. Shared by the WSGI path ([`serve`]) and the
/// no-interpreter path.
pub(super) fn gate_broken_boot(emitter: &Emitter, serving: &mut Serving, reload: &Option<Reload>) {
    let watching = reload.is_some() && serving.reload_source.is_some();
    match serving.broken_boot.take() {
        Some(sentence) if !watching => fail(emitter, serving.dev.as_ref(), &sentence),
        kept => serving.broken_boot = kept,
    }
}

/// Builds the routing table for `dev --learn`, reserving slot `0` for the
/// scheduler's unrouted-request fallback (`R26`, `R27`).
///
/// Slot `0` carries no pattern — [`RoutingTable::route`] can never select it —
/// and declared routes `0..N` are their manifest entries, shifted to `1..=N`
/// in exact manifest order with their original methods and patterns intact.
/// The table is built from the model [`RoutingTable::for_learn`] already holds:
/// no document is rendered and re-parsed.
pub(super) fn learn_routing_table(manifest: &Manifest) -> Result<RoutingTable, String> {
    RoutingTable::for_learn(manifest).map_err(|errors| errors.to_string())
}
