//! The reload **cycle** (§4.6): validate the save, stop the scheduler once no
//! view is left, then `execve` a fresh stage 1 that adopts `:8080`.

use std::ffi::CString;
use std::os::fd::{AsRawFd, BorrowedFd, OwnedFd};
#[cfg(feature = "python")]
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use blastit_events::{Component, ReloadReason};
use blastit_frame::Ctl;
use blastit_sys::{Pid, Signal, kill, pipe};

use crate::child::Deadline;
use crate::dev_reload;
use blastit_manifest::Manifest;

use super::load_probe::Pending;
use super::retry::Deferred;
use super::{Adoption, ComponentFds, Supervisor};

/// Where one reload cycle is (§4.6 steps 3–6).
///
/// The cycle never blocks inside a `poll` wakeup: [`Supervisor::apply_effects`]
/// asks the scheduler for the all-views transaction and records `Draining`; the
/// loop keeps polling (refusing new `SPAWN`s), and [`Supervisor::progress_cycle`]
/// stops the scheduler once no view is left, then execs.
pub(super) struct Cycle {
    stage: CycleStage,
    /// A bound on the wait, so a wedged scheduler is `SIGKILL`ed instead of
    /// keeping the listener up forever.
    pub(super) deadline: Deadline,
    /// The validated Blastfile text, in a sealed memory file: the replacement
    /// parses these bytes instead of re-reading the path (§4.6 step 6).
    handoff: OwnedFd,
    /// The unix-nanosecond instant the replacement's one-shot reconcile counts
    /// from: taken before the validated read, so a later save is a change.
    since: u128,
    /// The changed files this cycle applies, and why: a retry names them again.
    pub(super) files: Vec<PathBuf>,
    pub(super) reason: ReloadReason,
    /// Whether this is the one retry of an abandoned cycle (§4.6 step 4).
    pub(super) retried: bool,
    /// The reloads and hot notices that arrived while this cycle drained. None
    /// of them is applied by it; an abandon replays them once (`retry.rs`).
    pub(super) deferred: Deferred,
}

/// The two states of a cycle that can be observed between wakeups.
enum CycleStage {
    /// `Ctl::Reload` is out; wait for every view to be reaped.
    Draining,
    /// The scheduler was asked to stop; wait for it to be reaped.
    Stopping,
}

/// How long a cycle waits for the views to drain, and then for the scheduler.
pub(super) const CYCLE_GRACE: Duration = Duration::from_secs(10);

/// Clock allowance for the replacement's reconcile. The kernel stamps a write
/// with its coarse clock, which can trail the wall clock by a tick, so a save
/// made just after the validated read may carry an mtime a few milliseconds
/// before the instant taken there. Counting from that instant less this margin
/// keeps such a save a change (a tick is 1 to 10 ms).
///
/// The price is one-sided: a save made within this margin **before** the
/// validated read is seen again by the replacement, so one extra cycle runs and
/// applies the same bytes. That cycle is benign and rare (it needs a save just
/// before a validation that itself follows the debounce), and it is never a
/// lost save.
const SINCE_MARGIN: Duration = Duration::from_millis(25);

impl<'a> Supervisor<'a> {
    /// Starts the reload **cycle** for a change to a file every view's heap
    /// already holds (§4.6).
    ///
    /// Validate before touching anything: the manifest is re-read and re-parsed,
    /// and a changed Python source is compiled (never executed), so the common
    /// half-saved file is refused with the file's own sentence and no view, no
    /// scheduler and no listener is disturbed. Only a boot that passes all of
    /// that asks for the all-views transaction and, once no view is left, stops
    /// the scheduler and execs this image's replacement.
    ///
    /// Under `--learn` the manifest cycle does not run at all: the one-pass
    /// tally lives in this image and a re-exec would discard it (§4.6 step 0).
    ///
    /// Feature-independent: a `blastit dev` build without `python` runs the same
    /// cycle. Only the compile check of a changed Python source is `python`-only
    /// ([`Self::changed_sources_compile`]).
    pub(super) fn begin_cycle(&mut self, fire: &dev_reload::Fire) {
        // One cycle at a time (§4.6). A save that lands while this cycle drains
        // is deferred by the dispatcher, not restarted here: an abandoned drain
        // replays it once (`retry.rs`), and a drain that lands sees its mtime
        // after `since` in the replacement's reconcile.
        if self.cycle.is_some() {
            return;
        }
        if self.learn.is_some() {
            self.warn(
                "the Blastfile changed; restart `blastit dev --learn` to apply it".to_string(),
            );
            return;
        }
        if self.reload_source.is_none() {
            self.reload_all(fire);
            return;
        }
        self.start_cycle(&fire.files, fire.reason, false);
    }

    /// Validates the Blastfile and `files`, then starts the drain of a cycle
    /// that will replace this image (§4.6 steps 1–3). `retried` marks the one
    /// retry of an abandoned cycle. A refusal warns once and starts nothing, so
    /// the previous topology keeps serving.
    pub(super) fn start_cycle(&mut self, files: &[PathBuf], reason: ReloadReason, retried: bool) {
        // Taken before the read: a write after the read is stamped no earlier
        // than this, less the clock allowance.
        let since = unix_nanos(SystemTime::now()).saturating_sub(SINCE_MARGIN.as_nanos());
        let text = match crate::config::read_manifest(&self.cfg.manifest) {
            Ok(text) => text,
            Err(error) => {
                self.warn(error.sentence(&self.cfg.manifest));
                return;
            }
        };
        let manifest = match Manifest::parse_blastfile(&text, self.cfg.uid_base) {
            Ok((manifest, _warnings)) => manifest,
            Err(errors) => {
                self.warn(manifest_sentence(
                    &self.cfg.manifest,
                    errors.errors().first(),
                ));
                return;
            }
        };
        if !self.changed_sources_compile(files) {
            return;
        }
        let pending = Pending {
            since,
            manifest_text: text,
            manifest,
            files: files.to_vec(),
            reason,
            retried,
        };
        // The app must load before anything is drained: a probe asks first, and
        // the cycle drains only on an answer that allows it (#513).
        self.probe_or_drain(pending);
    }

    /// Hands the validated Blastfile to the replacement and drains the views
    /// (§4.6 steps 2–3). Called once the save is known to be applicable.
    pub(super) fn drain_cycle(&mut self, pending: Pending) {
        let Pending {
            since,
            manifest_text,
            manifest,
            files,
            reason,
            retried,
        } = pending;
        // The validated text is handed over before anything is emitted or
        // drained, so a refusal here (oversize, a full pipe) keeps the previous
        // topology serving and has cost nothing.
        let handoff = match super::handoff::send(&manifest_text) {
            Ok(handoff) => handoff,
            Err(message) => {
                self.warn(message);
                return;
            }
        };
        // One `dev.reload` naming "every route serving after the reload" — the
        // new manifest's view routes, in order.
        let routes: Vec<String> = manifest
            .routes()
            .iter()
            .map(|route| route.name().to_string())
            .collect();
        self.emit_reload(&routes, &files, reason);
        // §4.6 step 2, before `Ctl::Reload`: dbproxy's allowlist is refreshed
        // from the new manifest's own pairs, so the first query a replacement
        // view runs is decided by the new grants. A refusal or a timeout keeps
        // the previous grants and warns once; the retirement below continues
        // either way, because a dev save never fails and never blocks.
        self.refresh_policy(&manifest);
        self.send_ctl(&Ctl::Reload);
        self.reloading = true;
        self.cycle = Some(Cycle {
            stage: CycleStage::Draining,
            deadline: Deadline::after(CYCLE_GRACE),
            handoff,
            since,
            files,
            reason,
            retried,
            deferred: Deferred::default(),
        });
    }

    /// Refuses a save whose changed `preload` Python source does not compile
    /// (§4.6 step 1), and returns `false` after the one warning that names it.
    ///
    /// A deleted file or a non-`.py` file is not checked; the manifest itself is
    /// never a source. A save this boot cannot preflight (no interpreter) warns
    /// and is let through, so the reload is never abandoned silently.
    #[cfg(feature = "python")]
    fn changed_sources_compile(&self, files: &[PathBuf]) -> bool {
        // A `preload` module mid-write is the same story one import later: the
        // old preload keeps serving until every changed module compiles.
        for path in files {
            if path == &self.cfg.manifest {
                continue;
            }
            if path.extension().and_then(std::ffi::OsStr::to_str) != Some("py") {
                continue;
            }
            let Ok(bytes) = std::fs::read(path) else {
                // A deleted file is not a half-written one: the import that
                // fails is the boot's own sentence, after the exec.
                continue;
            };
            // `PyCode::compile` with `PyCodeInput::File`, in the preloaded
            // parent, through the frozen vtable (design §1.2.1 item 4): compile
            // only, no import and no execution. The refusal the `dev` reload
            // path prints is the shim's own `<path>: <message>` sentence.
            let Some(runtime) = self.runtime else {
                // One file this boot cannot preflight is not the whole cycle: warn
                // (the save is named) and keep checking the rest, never abandon the
                // reload silently.
                self.warn(format!(
                    "{}: this boot has no interpreter to compile with; the save was not \
                     checked",
                    path.display()
                ));
                continue;
            };
            if let Err(err) = runtime.check_syntax(&bytes, path.as_os_str().as_bytes()) {
                self.warn(crate::py::refusal_message(&err));
                return false;
            }
        }
        true
    }

    /// A build without `python` has no interpreter to compile a changed source
    /// with, so there is no syntax check to run and nothing to refuse here.
    #[cfg(not(feature = "python"))]
    fn changed_sources_compile(&self, _files: &[PathBuf]) -> bool {
        true
    }

    /// Moves a cycle along: stop the scheduler once no view is left, then
    /// replace this image (§4.6 steps 4–6).
    pub(super) fn progress_cycle(&mut self) {
        let Some(cycle) = self.cycle.as_mut() else {
            return;
        };
        let expired = cycle.deadline.expired();
        match cycle.stage {
            CycleStage::Draining => {
                if self.children.is_empty() {
                    // Only the scheduler: `http` keeps the listener and every
                    // accepted connection, dbproxy is untouched. `DRAIN` makes
                    // the scheduler answer what is still queued (a `503` with
                    // `Retry-After`: no worker is left to take it) and exit on
                    // its own, so no queued request is dropped unanswered (§4.6
                    // step 5, bug #318).
                    self.send_ctl(&Ctl::Drain);
                    if let Some(cycle) = self.cycle.as_mut() {
                        cycle.stage = CycleStage::Stopping;
                        cycle.deadline = Deadline::after(CYCLE_GRACE);
                    }
                } else if expired {
                    // Never `kill_all`: that would signal `http` and dbproxy
                    // too, and their exits are fatal — one request stuck in a
                    // view would turn every save into a dead dev tree. The
                    // cycle is abandoned instead, and retried once (`retry.rs`);
                    // the old topology keeps serving, and a warning names the route(s)
                    // that would not
                    // drain (§4.6 step 4, `R9`).
                    let wedged = self.wedged_routes();
                    self.abandon_cycle(&wedged);
                }
            }
            CycleStage::Stopping => {
                if self.scheduler_pid().is_none() {
                    let Some(cycle) = self.cycle.take() else {
                        return;
                    };
                    self.reloading = false;
                    self.exec_cycle(cycle);
                } else if expired && let Some(pid) = self.scheduler_pid() {
                    let _ = kill(pid, Signal::KILL);
                }
            }
        }
    }

    /// The routes whose views kept a cycle from draining.
    fn wedged_routes(&self) -> Vec<String> {
        let mut routes: Vec<String> = self
            .children
            .pids()
            .filter_map(|pid| self.children.route_of(pid))
            .filter_map(|route| self.routes.get(route))
            .map(|route| route.name.clone())
            .collect();
        routes.sort();
        routes.dedup();
        routes
    }

    /// The scheduler's pid, while it is still a live component.
    fn scheduler_pid(&self) -> Option<Pid> {
        self.components
            .iter()
            .find(|(_, component)| **component == Component::Scheduler)
            .and_then(|(pid, _)| Pid::from_raw(*pid))
    }

    /// Replaces this image with a fresh stage 1 that adopts `:8080` (§4.6 step 6).
    ///
    /// An `execve` that returns is fatal: there is no event loop left to rebuild,
    /// and a half-started reload must never keep serving.
    fn exec_cycle(&mut self, cycle: Cycle) -> ! {
        let Cycle { handoff, since, .. } = cycle;
        let Some(source) = self.reload_source.as_ref() else {
            self.fail("reload: there is no stage-1 program to re-exec");
        };
        let Some(adoption) = self.adoption.take() else {
            self.fail("reload: this boot forked no components to adopt");
        };
        let document = match adoption_document(&adoption) {
            Ok(document) => document,
            Err(message) => self.fail(&message),
        };
        // The configuration bytes this image was started with, on a fresh pipe.
        let (config_read, config_write) = match pipe() {
            Ok(pair) => pair,
            Err(err) => self.fail(&format!("reload: the configuration pipe: {err}")),
        };
        let (adopt_read, adopt_write) = match pipe() {
            Ok(pair) => pair,
            Err(err) => self.fail(&format!("reload: the adoption pipe: {err}")),
        };
        {
            use std::io::Write as _;
            for (fd, bytes) in [
                (config_write, source.config.as_slice()),
                (adopt_write, document.as_slice()),
            ] {
                let mut file = std::fs::File::from(fd);
                if let Err(err) = file.write_all(bytes) {
                    self.fail(&format!("reload: writing the reload pipes: {err}"));
                }
            }
        }

        let mut argv: Vec<CString> = source.program.clone();
        for token in [
            "--stage=1".to_string(),
            format!("--config-fd={}", config_read.as_raw_fd()),
            format!("--dev-root={}", source.dev_root.display()),
            format!("--dev-host={}", source.dev_host),
            "--dev-reload=on".to_string(),
            format!("--dev-reload-since={since}"),
            format!("--dev-adopt-fd={}", adopt_read.as_raw_fd()),
            format!("--dev-manifest-fd={}", handoff.as_raw_fd()),
        ] {
            match CString::new(token) {
                Ok(token) => argv.push(token),
                Err(_) => self.fail("reload: a reload argument contains a NUL byte"),
            }
        }
        let mut keep = vec![
            config_read.as_raw_fd(),
            adopt_read.as_raw_fd(),
            handoff.as_raw_fd(),
            adoption.chan.as_raw_fd(),
            adoption.http.stdout,
            adoption.http.stderr,
            adoption.http.events,
        ];
        if let Some(dbproxy) = &adoption.dbproxy {
            keep.extend([dbproxy.stdout, dbproxy.stderr, dbproxy.events]);
        }
        if let Some((obs, ctl)) = adoption.learn {
            keep.push(obs);
            if let Some(ctl) = ctl {
                keep.push(ctl);
            }
        }
        if let Some(policy) = &adoption.policy {
            keep.push(policy.as_raw_fd());
        }
        if let Some((lib, shim)) = &adoption.py_fds {
            keep.push(lib.as_raw_fd());
            keep.push(shim.as_raw_fd());
        }
        for fd in keep {
            // SAFETY: every number came from a descriptor this process owns.
            let borrowed = unsafe { BorrowedFd::borrow_raw(fd) };
            if let Err(err) = blastit_sys::set_cloexec(borrowed, false) {
                self.fail(&format!("reload: clearing FD_CLOEXEC: {err}"));
            }
        }
        let env: Vec<(String, String)> = std::env::vars_os()
            .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
            .collect();
        let Some(program) = argv.first().cloned() else {
            self.fail("reload: the stage-1 program prefix is empty");
        };
        if let Err(err) = blastit_sys::restore_signal_mask_in_child(self.mask) {
            self.fail(&format!("reload: restoring the signal mask: {err}"));
        }
        crate::coverage::flush();
        let err = blastit_sys::exec(&program, &argv, &env);
        // A reload that never started must not keep serving.
        self.kill_all();
        crate::logs::write_line(libc::STDERR_FILENO, &format!("reload: exec stage 1: {err}"));
        crate::coverage::flush();
        // SAFETY: init is exiting; `_exit` runs no handler and cannot deadlock.
        unsafe { libc::_exit(1) }
    }
}

/// One `Blastfile` refusal as the editor sentence: `<path>:<line>:<col>: …`.
///
/// The cycle reports the **first** problem only: one event, one sentence, and
/// the previous topology keeps serving (§4.6 step 1). A refusal with no
/// position (a structural read error) still carries the path.
fn manifest_sentence(
    path: &std::path::Path,
    error: Option<&blastit_manifest::ManifestError>,
) -> String {
    match error {
        Some(error) => format!("{}: {error}", path.display()),
        None => format!("{}: refused", path.display()),
    }
}

/// The adoption document of §4.6 step 6, UTF-8 JSON and bounded.
///
/// Unknown or missing key in the new image refuses the boot; every descriptor
/// named here was cleared of `FD_CLOEXEC` by [`Supervisor::exec_cycle`]. It is
/// written as one line so a bound of 4096 bytes is a fact about the document
/// a test can check, not a hope.
fn adoption_document(adoption: &Adoption) -> Result<Vec<u8>, String> {
    let component = |fds: &ComponentFds| {
        serde_json::json!({
            "pid": fds.pid,
            "stdout": fds.stdout,
            "stderr": fds.stderr,
            "events": fds.events,
        })
    };
    let mut document = serde_json::json!({
        "version": 1,
        "http": component(&adoption.http),
        "chan": adoption.chan.as_raw_fd(),
    });
    if let Some(dbproxy) = &adoption.dbproxy {
        document["dbproxy"] = component(dbproxy);
    }
    if let Some((obs, ctl)) = adoption.learn {
        document["learn"] = match ctl {
            Some(ctl) => serde_json::json!({ "obs": obs, "ctl": ctl }),
            None => serde_json::json!({ "obs": obs }),
        };
    }
    if let Some(policy) = &adoption.policy {
        document["policy"] = serde_json::json!(policy.as_raw_fd());
    }
    // §1.2.1 item 6: the Python handoff crosses the same barrier, so the next
    // image re-verifies the objects instead of re-opening them by path.
    if let Some((lib, shim)) = &adoption.py_fds {
        document["py_lib"] = serde_json::json!(lib.as_raw_fd());
        document["py_shim"] = serde_json::json!(shim.as_raw_fd());
    }
    serde_json::to_vec(&document).map_err(|err| format!("reload: the adoption document: {err}"))
}

/// `at` as unix nanoseconds, the form `--dev-reload-since` carries. A clock
/// before the epoch reads as 0.
fn unix_nanos(at: SystemTime) -> u128 {
    at.duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos())
}
