//! The live-reload glue of the supervisor: the one boot-time watcher, the
//! `dev.reload` events, and the all-views `Ctl::Reload` (§4.1, §4.6, §4.7).

use std::path::PathBuf;

use blastit_events::{
    Component, DevReload, DevReloadUnavailable, Event, EventKind, ManifestWarning, ReloadBoot,
    ReloadReason,
};
use blastit_frame::Ctl;

use crate::config::Config;
#[cfg(feature = "python")]
use crate::dev_reload::Class;
use crate::dev_reload::{self, Reload, ReloadConfig, SystemClock};
use crate::logs::Emitter;

use super::Supervisor;

impl<'a> Supervisor<'a> {
    /// One `dev.reload` and one `Ctl::Reload` for **every** view (§4.6).
    ///
    /// `routes` is the whole set of view routes in routing order — the event
    /// says what the reload replaced, and the frame carries no route at all:
    /// there is no per-view restart to name.
    pub(super) fn reload_all(&mut self, fire: &dev_reload::Fire) {
        self.reload_everything(fire.files.as_slice(), fire.reason);
    }

    /// The all-views transaction for `files`: one event, then `Ctl::Reload`.
    fn reload_everything(&mut self, files: &[PathBuf], reason: ReloadReason) {
        let routes: Vec<String> = self.routes.iter().map(|route| route.name.clone()).collect();
        self.emit_reload(&routes, files, reason);
        // The file every worker will run was just saved, so the
        // boot's `EntryPin` is stale by definition. Re-record it **before** the
        // old workers are retired: a replacement worker forked from the old pin
        // would answer every request with "changed since this boot recorded it",
        // which is `500` for a save that is exactly what dev promises to serve.
        #[cfg(feature = "php")]
        self.repin_php_bindings();
        // The same for a Node view's entry (`ADR-0018` point 6): the restarted views
        // pin what is saved now, and a refusal is one warning with the old pin kept.
        #[cfg(feature = "node")]
        self.repin_node_entry();
        self.send_ctl(&Ctl::Reload);
    }

    /// Re-records a Node boot's entry after a save (`ADR-0018` point 6). A refusal
    /// is one `manifest.warning`, and the old pin keeps refusing the path.
    #[cfg(feature = "node")]
    fn repin_node_entry(&mut self) {
        if self.dev.is_none() || self.reload.is_none() {
            return;
        }
        if let Some(boot) = self.node.as_mut()
            && let Err(message) = boot.repin_entry()
        {
            self.warn(message);
        }
    }

    /// The hot path (`ADR-0018` point 6): each view that holds one of `files` is
    /// told which changed, and no view restarts. Only the views the notice reached
    /// are named in the event. A refused notice falls back to the all-views
    /// reload, so no view is left serving code it was not told changed.
    pub(super) fn reload_hot(&mut self, files: &[PathBuf], sources: &[u16]) {
        let routes: Vec<String> = sources
            .iter()
            .filter_map(|source| self.routes.get(usize::from(*source)))
            .map(|route| route.name.clone())
            .collect();
        self.emit_reload(&routes, files, ReloadReason::Loaded);
    }

    /// Re-records every PHP slot's `entrypoint php` after a save (§4.6).
    ///
    /// Only a boot whose watcher is live gets here: `--no-reload`
    /// and a `fanotify` group that could not start (an `EPERM`: a seccomp filter
    /// or, on kernels < 5.13, a missing capability, so `boot_reload` publishes
    /// `dev.reload.unavailable` and hands back `None`) are one thing — no live
    /// reload is running, so the boot's pin
    /// stands. A slot with no binding is skipped, and a refusal — the file
    /// mid-save, or a symlink that now points out of the manifest directory — is
    /// one `manifest.warning`, with the previous pin kept, so the worker keeps
    /// refusing that path instead of running something the boot did not resolve.
    #[cfg(feature = "php")]
    fn repin_php_bindings(&mut self) {
        if self.dev.is_none() || self.reload.is_none() {
            return;
        }
        let mut failures: Vec<String> = Vec::new();
        for binding in self.php.iter_mut().flatten() {
            let dir = binding.document_root.clone();
            let declared = binding.declared_entry.clone();
            if let Err(message) = binding.repin_entry(&dir, &declared) {
                failures.push(message);
            }
        }
        for message in failures {
            self.warn(message);
        }
    }

    /// One `dev.reload` in the §4.9 shape.
    pub(super) fn emit_reload(
        &self,
        routes: &[String],
        files: &[std::path::PathBuf],
        reason: ReloadReason,
    ) {
        let files: Vec<String> = files
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        self.emitter.emit(&Event::now(
            Component::Init,
            EventKind::DevReload(DevReload::new(routes.to_vec(), files, reason)),
        ));
    }
}

/// Boots the one dev-only live-reload watcher (`ADR-0014`, design §4.1).
///
/// Called by stage 1 on a `dev` boot with reload on — before the application's
/// first import on a WSGI boot (so the `preload` phase's files are watched too)
/// and before `ready` on a `php`-only standalone build, which serves its views
/// without an interpreter. Returns `None` — and exactly one
/// `dev.reload.unavailable` — for every row of the failure ladder: there is no
/// retry and no second watcher (§4.7). Production, `check` and a dev boot with
/// reload off never call it.
#[must_use]
pub fn boot_reload(cfg: &Config, emitter: &Emitter, fault: Option<&str>) -> Option<Reload> {
    use std::os::unix::ffi::OsStringExt;

    // The union is absolute-only (§4.4): the app root comes from the `dev` boot
    // and `./Blastfile` is the dev default, so both are made absolute before the
    // policy sees them. A relative root would mark the right inode under a
    // relative name, and every event for a file beside the manifest would then be
    // joined as `./name` and miss the union.
    let root = PathBuf::from(std::ffi::OsString::from_vec(cfg.cwd.clone()?));
    let root = std::path::absolute(&root).ok()?;
    let manifest = std::path::absolute(&cfg.manifest).ok()?;
    let filesystem = blastit_sys::fanotify::filesystem_type(&root)
        .unwrap_or("unknown")
        .to_string();
    // The debug-only fault seam: `BLASTIT_TEST_RELOAD_FAULT=open`
    // makes the boot take the ladder's `EPERM` row, so a critical test can
    // witness "one `dev.reload.unavailable`, then serve" against real
    // processes. Stage 0 read the variable before the environment was stripped
    // and carried it in the configuration document; a release build has
    // neither the name nor the member.
    if fault == Some(FAULT_OPEN) {
        // An injected errno is not this process's refusal: no `/proc` read.
        let why = dev_reload::Unavailable {
            errno: libc::EPERM,
            filesystem,
            cause: None,
        };
        reload_unavailable(emitter, &why);
        return None;
    }
    let (watcher, poll) = match dev_reload::open() {
        Ok(pair) => pair,
        Err(err) => {
            // The process's own state is read here, at the refusal, and passed
            // down as data: nothing downstream reads `/proc`.
            let facts = dev_reload::read_facts();
            let why = dev_reload::Unavailable::of(&err, &filesystem).with_permission_cause(facts);
            reload_unavailable(emitter, &why);
            return None;
        }
    };
    let config = ReloadConfig::new(root, manifest, filesystem.clone());
    match Reload::boot(config, Box::new(watcher), poll, Box::new(SystemClock)) {
        Ok(mut reload) => {
            // `ENOSPC` (or the marks cap) boots and keeps the marks it placed,
            // but it owes the ladder's one warning: the boot line must not print
            // `reload: on` over a policy that can never mark again (§4.7, T32).
            if let Some(why) = reload.take_latch() {
                let facts = dev_reload::read_facts();
                reload_unavailable(emitter, &why.with_permission_cause(facts));
            }
            Some(reload)
        }
        Err(why) => {
            let facts = dev_reload::read_facts();
            reload_unavailable(emitter, &why.with_permission_cause(facts));
            None
        }
    }
}

/// The `preload` phase's report socket: source [`dev_reload::PRELOAD_SOURCE`],
/// registered before the first import (§4.1 step 3).
///
/// Its paths are `pre_fork`: the boot imported them, so the heap every view was
/// forked from is stale when one changes (§4.4).
///
/// # Errors
///
/// The `socketpair` errno, which a normal boot never sees.
#[cfg(feature = "python")]
pub fn open_preload_report(
    reload: &mut Reload,
) -> std::io::Result<std::os::unix::net::UnixDatagram> {
    let (read, write) = dev_reload::report_socket()?;
    reload.policy().reports().register(
        read.into(),
        dev_reload::PRELOAD_SOURCE,
        Class::Loaded,
        true,
    );
    // The **shim** owns the write end now: it adopts this descriptor and sends
    // the `preload` phase's boot batch through it (`boot::report_boot`). This
    // process keeps the read end in the policy above, and nothing else — a
    // second writer would be a second source's batch.
    write.set_nonblocking(true)?;
    Ok(write)
}

/// The one fault the debug-only reload seam injects (§4.6 step 5, `T31`).
#[cfg(debug_assertions)]
pub const FAULT_OPEN: &str = "open";

/// The fault seam in a release build can never match: it has no name.
#[cfg(not(debug_assertions))]
pub const FAULT_OPEN: &str = "\u{0}release-has-no-seam";

/// The live-reload boot line, as an event (§4.7 `reload`).
///
/// One event, emitted exactly once by a boot whose marking pass placed marks:
/// `directories` is how many directories it marked. It is deliberately no
/// longer free text printed beside the stream — a `json` boot carries it on the
/// machine stream, and a `pretty` one puts it in the same columns as every
/// other line, with `1 directory` spelled in the singular.
pub fn announce_reload(emitter: &Emitter, dirs: usize) {
    emitter.emit(&Event::now(
        Component::Init,
        EventKind::Reload(ReloadBoot::new(u32::try_from(dirs).unwrap_or(u32::MAX))),
    ));
}

/// The one `dev.reload.unavailable` the ladder emits (§4.7).
///
/// One event, emitted exactly once: a refused boot, and the `ENOSPC`/`MAX_MARKS`
/// row that stops marking while the marks already placed keep watching. Its
/// pretty sentence names the errno and the filesystem, never a value.
pub(crate) fn reload_unavailable(emitter: &Emitter, why: &dev_reload::Unavailable) {
    let plain = DevReloadUnavailable::new(why.errno_name(), why.filesystem.clone());
    // A cause is only ever set on an `EPERM` (`with_permission_cause`), which
    // the event accepts; any other pairing falls back to the plain record.
    let info = match why.cause.map(|cause| plain.clone().with_cause(cause)) {
        Some(Some(explained)) => explained,
        _ => plain,
    };
    emitter.emit(&Event::now(
        Component::Init,
        EventKind::DevReloadUnavailable(info),
    ));
}

/// The one mid-run `manifest.warning` of a watcher that latched dead (§4.7).
///
/// Not the boot event: the design separates "serve without reload" from
/// "reload stopped while serving", and the sentence says which errno ended it.
pub(crate) fn reload_stopped(emitter: &Emitter, why: &dev_reload::Unavailable) {
    emitter.emit(&Event::now(
        Component::Init,
        EventKind::ManifestWarning(ManifestWarning::new(format!(
            "live reload stopped: {}; restart blastit dev",
            why.errno_name()
        ))),
    ));
}
