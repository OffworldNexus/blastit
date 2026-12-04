//! The reload **cycle** (§4.6): validate the save, stop the scheduler once no
//! view is left, then `execve` a fresh stage 1 that adopts `:8080`.

use std::ffi::CString;
use std::os::fd::{AsRawFd, BorrowedFd};
#[cfg(feature = "python")]
use std::os::unix::ffi::OsStrExt;
use std::time::{Duration, Instant, SystemTime};

use blastit_events::Component;
#[cfg(feature = "python")]
use blastit_frame::Ctl;
use blastit_sys::{Pid, Signal, kill, pipe};

use crate::child::Deadline;
#[cfg(feature = "python")]
use crate::dev_reload;
#[cfg(feature = "python")]
use blastit_manifest::Manifest;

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
}

/// The two states of a cycle that can be observed between wakeups.
#[cfg_attr(not(feature = "python"), allow(dead_code))]
enum CycleStage {
    /// `Ctl::Reload` is out; wait for every view to be reaped.
    Draining,
    /// The scheduler was asked to stop; wait for it to be reaped.
    Stopping,
}

/// How long a cycle waits for the views to drain, and then for the scheduler.
const CYCLE_GRACE: Duration = Duration::from_secs(10);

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
    #[cfg(feature = "python")]
    pub(super) fn begin_cycle(&mut self, fire: &dev_reload::Fire) {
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
        let manifest = match crate::config::read_manifest(&self.cfg.manifest) {
            Ok(text) => match Manifest::parse_blastfile(&text, self.cfg.uid_base) {
                Ok((manifest, _warnings)) => manifest,
                Err(errors) => {
                    self.warn(manifest_sentence(
                        &self.cfg.manifest,
                        errors.errors().first(),
                    ));
                    return;
                }
            },
            Err(error) => {
                self.warn(error.sentence(&self.cfg.manifest));
                return;
            }
        };
        // A `preload` module mid-write is the same story one import later: the
        // old preload keeps serving until every changed module compiles.
        for path in &fire.files {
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
                return;
            }
        }
        // One `dev.reload` naming "every route serving after the reload" — the
        // new manifest's view routes, in order.
        let routes: Vec<String> = manifest
            .routes()
            .iter()
            .map(|route| route.name().to_string())
            .collect();
        self.emit_reload(&routes, &fire.files, fire.reason);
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
        });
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
                    // accepted connection, dbproxy is untouched.
                    if let Some(pid) = self.scheduler_pid()
                        && let Err(err) = kill(pid, Signal::TERM)
                    {
                        self.warn(format!("stopping the scheduler for a reload: {err}"));
                    }
                    self.cycle = Some(Cycle {
                        stage: CycleStage::Stopping,
                        deadline: Deadline::after(CYCLE_GRACE),
                    });
                } else if expired {
                    // Never `kill_all`: that would signal `http` and dbproxy
                    // too, and their exits are fatal — one request stuck in a
                    // view would turn every save into a dead dev tree. The
                    // cycle is abandoned instead, the old topology keeps
                    // serving, and one warning names the route that would not
                    // drain (§4.6 step 4, `R9`).
                    let wedged = self.wedged_routes();
                    self.abandon_cycle(&wedged);
                }
            }
            CycleStage::Stopping => {
                if self.scheduler_pid().is_none() {
                    self.cycle = None;
                    self.reloading = false;
                    self.exec_cycle();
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

    /// Drops a cycle whose views never drained, and says so once.
    ///
    /// Nothing is signalled: `http`, dbproxy and the scheduler keep running
    /// with the topology that was serving, which is the only outcome that
    /// cannot kill a `dev` tree over one slow request. The scheduler already
    /// has the all-views transaction, so the next request gets a fresh view and
    /// a later save can try again.
    fn abandon_cycle(&mut self, wedged: &[String]) {
        self.cycle = None;
        self.reloading = false;
        self.warn(abandoned_cycle_warning(wedged));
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
    fn exec_cycle(&mut self) -> ! {
        let Some(source) = self.reload_source.as_ref() else {
            self.fail("reload: there is no stage-1 program to re-exec");
        };
        let Some(adoption) = self.adoption.take() else {
            self.fail("reload: this boot forked no components to adopt");
        };
        #[cfg(debug_assertions)]
        reload_pause();
        let since = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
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
        ] {
            match CString::new(token) {
                Ok(token) => argv.push(token),
                Err(_) => self.fail("reload: a reload argument contains a NUL byte"),
            }
        }
        let mut keep = vec![
            config_read.as_raw_fd(),
            adopt_read.as_raw_fd(),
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
#[cfg(feature = "python")]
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

/// The one sentence a cycle owes when it is abandoned (§4.6 step 4).
///
/// It names the route(s) that would not drain, so the operator knows what to
/// look at, and it says the reload did not happen — never a silent drop.
fn abandoned_cycle_warning(wedged: &[String]) -> String {
    let names = match wedged {
        [] => "a view".to_string(),
        routes => routes
            .iter()
            .map(|route| format!("\"{route}\""))
            .collect::<Vec<_>>()
            .join(", "),
    };
    format!(
        "live reload: route {names} kept a view alive for {}s; the reload was abandoned, \
         the previous topology keeps serving — save again to retry",
        CYCLE_GRACE.as_secs()
    )
}

/// The debug-only rendezvous between "the scheduler is stopped" and the
/// `execve` (§4.6 step 5, `T31`).
///
/// `BLASTIT_TEST_RELOAD_PAUSE` names a path; the supervisor creates
/// `<path>.ready` and waits (bounded) for `<path>.go`, so a test can save a
/// tracked file precisely in the no-watcher window. Compiled out of a release
/// build — an environment variable that holds a boot open before it re-execs is
/// a denial-of-service surface in a shipped image, the same reason
/// `BLASTIT_TEST_SWAP_POINT` is debug-only.
#[cfg(debug_assertions)]
fn reload_pause() {
    use std::ffi::OsString;
    let Some(path) = std::env::var_os("BLASTIT_TEST_RELOAD_PAUSE") else {
        return;
    };
    let append = |suffix: &str| {
        let mut name = OsString::from(&path);
        name.push(suffix);
        std::path::PathBuf::from(name)
    };
    let ready = append(".ready");
    let go = append(".go");
    let _ = std::fs::write(&ready, b"ready\n");
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if go.exists() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}
