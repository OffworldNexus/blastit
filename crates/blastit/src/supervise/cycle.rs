//! The reload **cycle** (§4.6): validate the save, check the app before the scheduler
//! is stopped, then `execve` a fresh stage 1 that adopts `:8080`. The re-exec itself is
//! `reexec.rs`.

use std::os::fd::OwnedFd;
#[cfg(feature = "python")]
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use blastit_events::{Component, ReloadReason};
use blastit_frame::Ctl;
use blastit_sys::{Pid, Signal, kill};

use crate::child::Deadline;
use blastit_manifest::Manifest;

use super::Supervisor;
use super::load_probe::{LoadProbe, Pending};
use super::retry::Deferred;
use super::then::Then;

/// Where one reload cycle is (§4.6 steps 3–6).
///
/// The cycle never blocks inside a `poll` wakeup: [`Supervisor::apply_effects`]
/// asks the scheduler for the all-views transaction and records `Draining`; the
/// loop keeps polling (refusing new `SPAWN`s), and [`Supervisor::progress_cycle`]
/// checks the app and stops the scheduler once no view is left, then execs.
pub(super) struct Cycle {
    stage: CycleStage,
    /// A bound on the wait, so a wedged scheduler is `SIGKILL`ed instead of
    /// keeping the listener up forever.
    pub(super) deadline: Deadline,
    /// The validated Blastfile text, in a sealed memory file: the replacement
    /// parses these bytes instead of re-reading the path (§4.6 step 6).
    pub(super) handoff: OwnedFd,
    /// The unix-nanosecond instant the replacement's one-shot reconcile counts
    /// from: taken before the validated read, so a later save is a change.
    pub(super) since: u128,
    /// The changed files this cycle applies, and why: a retry names them again.
    pub(super) files: Vec<PathBuf>,
    pub(super) reason: ReloadReason,
    /// Whether this is the one retry of an abandoned cycle (§4.6 step 4).
    pub(super) retried: bool,
    /// The reloads and hot notices that arrived while this cycle drained. None
    /// of them is applied by it; an abandon replays them once (`retry.rs`).
    pub(super) deferred: Deferred,
}

/// The states of a cycle that can be observed between wakeups.
enum CycleStage {
    /// `Ctl::Reload` is out; wait for every view to be reaped.
    Draining,
    /// No view is left, and a probe checks the app the disk holds before the scheduler
    /// is stopped (#537). The scheduler stays up, and while `reloading` is set init
    /// holds every `SPAWN` (`held.rs`), so a request for the route waits in the queue.
    /// If the check passes, `DRAIN` follows at once and every request still queued is
    /// answered `503` with `Retry-After` (the scheduler's `draining` reason); the
    /// replacement serves what comes after. If the check refuses, the cycle is abandoned
    /// and the save's error is set (#643): requests for the app answer the error page
    /// until a save that loads, and the views the cycle held are forked as before. A
    /// request still queued after `BLASTIT_QUEUE_TIMEOUT` is answered `503` either way.
    Checking,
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

impl Cycle {
    /// Whether a probe is checking the app: no view is left and the scheduler is not
    /// yet stopped, so no poll timeout is owed to the cycle.
    pub(super) fn checking(&self) -> bool {
        matches!(self.stage, CycleStage::Checking)
    }
}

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
    pub(super) fn begin_cycle(&mut self, files: &[PathBuf], reason: ReloadReason) {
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
            self.reload_everything(files, reason);
            return;
        }
        // An app check is running: the cycle waits for its verdict, then replays (#643).
        if self.app_probe_running() {
            self.hold_cycle(files, reason);
            return;
        }
        self.start_cycle(files, reason, false);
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
                self.refuse_save(&error.sentence(&self.cfg.manifest));
                return;
            }
        };
        let manifest = match Manifest::parse_blastfile(&text, self.cfg.uid_base) {
            Ok((manifest, _warnings)) => manifest,
            Err(errors) => {
                self.refuse_save(&manifest_sentence(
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
        self.ask_probe(Then::Drain(Box::new(pending)));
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
                self.refuse_save(&message);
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
    fn changed_sources_compile(&mut self, files: &[PathBuf]) -> bool {
        // A `preload` module mid-write is the same story one import later: the
        // the save is refused, and requests answer the error page, until every changed module
        // compiles.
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
                // A first boot whose app did not import has no runtime, but the load probe
                // that checks this save imports the app in its own child (#679), so the probe
                // is the check and no warning is owed for it.
                if self.probe_possible() {
                    continue;
                }
                // One file this boot cannot preflight is not the whole cycle: warn
                // (the save is named) and keep checking the rest, never abandon the
                // reload silently.
                self.warn_not_checked(path);
                continue;
            };
            if let Err(err) = runtime.check_syntax(&bytes, path.as_os_str().as_bytes()) {
                self.refuse_save(&crate::py::refusal_message(&err));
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

    /// The one warning a changed Python file owes when no check of it can run: the save is named,
    /// and the reload goes on (#643).
    #[cfg(feature = "python")]
    fn warn_not_checked(&self, path: &std::path::Path) {
        self.warn(format!(
            "{}: this boot has no interpreter to compile with; the save was not checked",
            path.display()
        ));
    }

    /// Moves a cycle along: check the app and stop the scheduler once no view is
    /// left, then replace this image (§4.6 steps 4–6).
    pub(super) fn progress_cycle(&mut self) {
        // A shutdown abandons its cycle (`begin_shutdown`): nothing may exec over
        // the scheduler's channel once the process is leaving.
        if self.shutting_down {
            return;
        }
        let Some(cycle) = self.cycle.as_mut() else {
            return;
        };
        let expired = cycle.deadline.expired();
        match cycle.stage {
            CycleStage::Draining => {
                if self.children.is_empty() {
                    // A save this drain deferred is in the disk the replacement will
                    // import, and a broken app there ends the replacement (#537). It is
                    // checked first, while the scheduler still answers; without such a
                    // save the scheduler stops at once, as it always did.
                    if self.cycle_saves() > 0 {
                        self.ask_probe(Then::Stop);
                    } else {
                        self.finish_drain();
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
            // The probe owns the next move: `progress_probe` stops the scheduler or
            // abandons the cycle.
            CycleStage::Checking => {}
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

    /// Asks a probe whether the app loads, and decides with `then` once it has answered:
    /// a drain goes on, or a stop goes ahead, only on an answer that allows it. A draining
    /// cycle is in its `Checking` stage while the probe runs (#537). Without a probe (no
    /// interpreter in this boot, or the spawn failed) the decision is taken at once, as it
    /// was before the probe existed. A save that starts a check announces it with one
    /// `reload.check` line once the probe runs, so a slow import is never silent; a probe
    /// that replaces an unfinished one for the same save is [`Self::recheck`].
    pub(super) fn ask_probe(&mut self, then: Then) {
        self.run_check(then, true, 0);
    }

    /// Asks again within a check that was already announced: the answer moved (a save
    /// landed, or a file changed while the probe ran), so it is void. It is the same
    /// check, `moves` counts its re-checks, and it prints no second line.
    pub(super) fn recheck(&mut self, then: Then, moves: u8) {
        self.run_check(then, false, moves);
    }

    /// The one path both of [`Self::ask_probe`] and [`Self::recheck`] take. The app files
    /// are stamped only once a probe can run, and before the child is forked, so a write
    /// the child makes during its import is always after the stamp.
    fn run_check(&mut self, then: Then, announce: bool, moves: u8) {
        // Shutdown owns the exit (`shutdown.rs`): no check starts and nothing is decided, so
        // a save deferred by a drain cannot spawn a probe, or finish a drain, mid-shutdown.
        // Every probe is spawned here, so this gate is the whole of that guarantee.
        if self.shutting_down {
            return;
        }
        // An app check (a Node probe, a PHP compile) is never dropped for a cycle: the cycle
        // waits for its verdict (#643). Both are feature-independent, so a PHP-only build holds
        // a Blastfile cycle the same way.
        let then = if self.app_probe_running() {
            match then {
                Then::Drain(pending) => return self.hold_cycle(&pending.files, pending.reason),
                // A draining cycle never reaches here beside a check: `begin_cycle` holds it, so
                // `Stop` is kept only so that no decision is dropped.
                Then::Stop => return,
                reload => reload,
            }
        } else {
            then
        };
        self.drop_probe();
        // An entry with a check of its own (a Node probe view, a PHP compile) runs it (`app_check.rs`).
        if self.app_check_applies() {
            return self.run_app_check(then, announce, moves);
        }
        if !self.probe_possible() {
            return self.decide_unprobed(then);
        }
        let checked = self.cycle_saves();
        let seen = self.snapshot_app();
        let Some(spawned) = self.spawn_probe() else {
            // The probe that would check this save could not start, so the save goes ahead
            // unchecked. A boot with no runtime owes the warning it gave before the probe existed;
            // a boot with one compiled the save itself (#679).
            #[cfg(feature = "python")]
            if self.runtime.is_none() {
                for path in then
                    .files()
                    .iter()
                    .filter(|path| path.extension().and_then(std::ffi::OsStr::to_str) == Some("py"))
                {
                    self.warn_not_checked(path);
                }
            }
            return self.decide_unprobed(then);
        };
        if announce {
            self.notice(then.announcement("Python app"));
        }
        self.probe = Some(LoadProbe::started(spawned, then, checked, seen, moves));
        if let Some(cycle) = self.cycle.as_mut() {
            cycle.stage = CycleStage::Checking;
        }
    }

    /// The decision a probe would have taken, for a save that cannot be probed.
    pub(super) fn decide_unprobed(&mut self, then: Then) {
        match then {
            Then::Drain(pending) => self.drain_cycle(*pending),
            Then::Stop => self.finish_drain(),
            Then::Lint(save) => self.publish_reload(&save.files, save.reason),
            #[cfg(feature = "node")]
            Then::Reload(save) => self.reload_unprobed(*save),
        }
    }

    /// Stops the scheduler once no view is left (§4.6 step 5). `DRAIN` makes the
    /// scheduler answer what is still queued (a `503` with `Retry-After`: no worker
    /// is left to take it) and exit on its own, so no queued request is dropped
    /// unanswered (bug #318).
    pub(super) fn finish_drain(&mut self) {
        // The stage moves before the `DRAIN` is written: the write is the stop, so a
        // scheduler already gone at that moment is the expected exit, not a death.
        if let Some(cycle) = self.cycle.as_mut() {
            cycle.stage = CycleStage::Stopping;
            cycle.deadline = Deadline::after(CYCLE_GRACE);
        }
        // A reload's drain: what the scheduler never dispatched is handed back to
        // http for the replacement, not refused (`Ctl::ReloadDrain`).
        self.send_ctl(&Ctl::ReloadDrain);
    }

    /// Whether the scheduler's exit is the expected stop of a cycle: only in the
    /// `Stopping` stage (§4.6 step 5). Any other stage, a scheduler that dies while
    /// the views drain or while the app is checked, is a death.
    pub(super) fn scheduler_stopping(&self) -> bool {
        self.cycle
            .as_ref()
            .is_some_and(|cycle| matches!(cycle.stage, CycleStage::Stopping))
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
}

/// One `Blastfile` refusal as the editor sentence: `<path>:<line>:<col>: …`.
///
/// The cycle reports the **first** problem only: one sentence, and the save is refused
/// (§4.6 step 1, #643). A refusal with no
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

/// `at` as unix nanoseconds, the form `--dev-reload-since` carries. A clock
/// before the epoch reads as 0.
fn unix_nanos(at: SystemTime) -> u128 {
    at.duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos())
}
