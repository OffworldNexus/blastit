//! The load probe (#513): a reload's save is checked before any view is drained.
//!
//! A save that makes the app raise or never finish loading used to be found by the
//! replacement image, after the old views had gone, and that failure ended `blastit
//! dev`. Now a throwaway `blastit --role=load-probe` child loads the app first. Its end
//! decides: a clean exit that printed [`LOADED`] lets the cycle go on as it always did;
//! a refusal ([`REFUSED`] with its sentence on stderr), a clean exit without [`LOADED`]
//! (the app ended the process while it loaded) and a signal (the app crashed while it
//! loaded) refuse the save: one warning, and requests answer the error page until a save
//! that loads (#643). Any other end is inconclusive and goes on
//! as it always did, so a probe bug never refuses a good save. The probe's clock is the
//! supervisor's: `load_limit`, the limit the boot's own watchdog uses, after which the
//! probe is killed and the save refused.
//!
//! The probe checks a save twice over: before a cycle drains ([`Then::Drain`]), and
//! again before a draining cycle stops its scheduler, for a save that it deferred
//! (#537, [`Then::Stop`]). The second check is what keeps the replacement's import from
//! being the first to see a broken app.
//!
//! An answer covers the disk as it was when the probe was spawned. A change made while
//! it ran is seen two ways: the stamps of the app files the reload watcher holds are
//! compared with their stamps at spawn, which does not wait for the watcher's debounce;
//! and the deferred cycle saves are counted. Either change runs the check again
//! ([`Supervisor::recheck`]), at most [`MAX_MOVED_RECHECKS`] times, after which the save
//! is refused.
//!
//! Stated limits of that comparison: a file the watcher holds no stamp for is seen only
//! through the deferred-save count, and only if the watcher reports it before the answer;
//! and a rewrite that keeps the inode, the length and the mtime and ctime in one clock tick
//! (a same-length write within the kernel's coarse tick) is not seen by the stamp at all.
//!
//! A Node save (#643) is checked the same way, by a probe view polled from the loop
//! ([`Watch::Node`], `node_check.rs`): its verdict is `READY` or a refusal, and its
//! clock is the same limit.
//!
//! A PHP save (#643) is checked by a compile-only child ([`Watch::Php`], `app_check.rs`,
//! `blastit-view-php`'s `lint`). The reload goes on either way. A file that does not
//! compile is one warning and the error page until a save that compiles (#652). Only a
//! child that answers decides anything; a crash, a failed load and the limit say nothing,
//! so they never warn.

use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use blastit_events::ReloadReason;
use blastit_manifest::Manifest;
use blastit_sys::{ExitStatus, Pid, Signal};
#[cfg(feature = "node")]
use blastit_view_node::Check;
#[cfg(feature = "php")]
use blastit_view_php::lint::LintVerdict;
use rustix::io::Errno;
#[cfg(feature = "python")]
use std::os::fd::AsRawFd;

use crate::child::Deadline;

use super::Supervisor;
#[cfg(feature = "python")]
use super::probe_spawn;
use super::then::{Then, Watch};

/// The probe's exit status when the app did not load: its one sentence is on stderr.
pub(crate) const REFUSED: i32 = 3;

/// The last stderr line of a probe whose app loaded: written once `embed` returns, and
/// then the probe exits `0`. A clean exit without it is the app ending the process at
/// import, which refuses the save.
pub(crate) const LOADED: &str = "blastit: the Python app loaded";

/// How much of the probe's stderr is kept: its tail. The sentence (or [`LOADED`]) is
/// its last line, and a probe that writes without end must not block on a full pipe.
const STDERR_CAP: usize = 8 * 1024;

/// The sentence for a probe that refused but left no line behind.
const SILENT_REFUSAL: &str = "the Python app did not load, so the save was not applied";

/// What every refused save's warning ends with: the state the refusal leaves the app in
/// (#643). The scheduler answers requests with an error page until a save that loads.
const REFUSAL_ENDING: &str = "; requests answer an error page until a save that loads";

/// How many times one save's check runs again because its answer moved: a file changed
/// while the probe ran (the app's own import, or a save). The next moved answer after
/// these refuses the save, so a file rewritten on every import cannot hold the cycle.
pub(super) const MAX_MOVED_RECHECKS: u8 = 3;

/// The refusal for a save whose answers kept moving ([`MAX_MOVED_RECHECKS`]), for the app
/// `app` names (`Python app` or `Node app`).
fn kept_changing(app: &str) -> String {
    format!("the {app} kept changing while it was checked, so the save was not applied")
}

/// A file's identity and change stamps: inode, length, then the mtime and the ctime, each
/// as seconds and nanoseconds. Two equal stamps mean the file was neither written nor
/// replaced in between. `None` is a file that cannot be stat'ed.
pub(super) type Stamp = Option<(u64, u64, i64, i64, i64, i64)>;

/// A save a probe is checking: everything `start_cycle` validated, kept until the app
/// is known to load (or not).
pub(super) struct Pending {
    pub(super) since: u128,
    pub(super) manifest_text: String,
    pub(super) manifest: Manifest,
    pub(super) files: Vec<PathBuf>,
    pub(super) reason: ReloadReason,
    pub(super) retried: bool,
}

/// A running probe: what it is read through, its clock, what its answer decides, what the
/// app files looked like when it was spawned, and how many times this save's check has
/// already run again. A build without `python` or `node` never starts one.
#[cfg_attr(not(feature = "python"), allow(dead_code))]
pub(super) struct LoadProbe {
    pub(super) pid: Pid,
    /// `Some` once the child was reaped; its status decides the save.
    pub(super) exited: Option<ExitStatus>,
    pub(super) watch: Watch,
    pub(super) deadline: Deadline,
    pub(super) limit: Duration,
    pub(super) then: Then,
    /// The deferred cycle saves ([`Supervisor::cycle_saves`]) that predate this probe.
    pub(super) checked: usize,
    /// The stamps of the app files at spawn ([`Supervisor::snapshot_app`]).
    pub(super) seen: Vec<(PathBuf, Stamp)>,
    /// The re-checks of this save's check that came before this probe.
    pub(super) moves: u8,
}

/// What a probe that ended says about the save it checked.
enum Verdict {
    /// The app loaded, or the probe itself failed, which says nothing about the app: the
    /// save goes ahead as it always did.
    Proceed,
    /// The app did not load: the save is refused with this sentence.
    Refused(String),
}

impl Supervisor<'_> {
    /// Whether a probe can be spawned in this boot: a reload that re-execs, and the pinned
    /// interpreter descriptors. Asked before the app files are stamped, so a boot that cannot
    /// probe stamps nothing and spawns nothing.
    ///
    /// The descriptors are the whole requirement, not a live runtime: a first boot whose app
    /// did not import has no runtime (#679), and its save is checked by a probe child that
    /// loads its own interpreter from the same descriptors.
    #[cfg(feature = "python")]
    pub(super) fn probe_possible(&self) -> bool {
        self.reload_source.is_some()
            && self
                .adoption
                .as_ref()
                .is_some_and(|adoption| adoption.py_fds.is_some())
    }

    /// A build without `python` has no interpreter to load an app with: no probe.
    #[cfg(not(feature = "python"))]
    pub(super) fn probe_possible(&self) -> bool {
        false
    }

    /// Whether a save must take the reload cycle although no view's heap holds the file (#679).
    /// A boot whose app did not import has no interpreter, so the app can be served only from a
    /// fresh image: the watcher holds its file as a plain loaded file, which is not `pre_fork`.
    #[cfg(feature = "python")]
    pub(super) fn needs_fresh_image(&self) -> bool {
        self.runtime.is_none() && self.probe_possible()
    }

    /// A build without `python` has no interpreter, so no save needs a fresh image for it.
    #[cfg(not(feature = "python"))]
    pub(super) fn needs_fresh_image(&self) -> bool {
        false
    }

    /// Spawns the Python probe when [`Self::probe_possible`] holds. Returns the child, its
    /// stderr and its clock; `None` (the save goes ahead at once, as it always did) when
    /// the spawn fails.
    #[cfg(feature = "python")]
    pub(super) fn spawn_probe(&self) -> Option<(Pid, OwnedFd, Duration)> {
        if !self.probe_possible() {
            return None;
        }
        let source = self.reload_source.as_ref()?;
        let (lib, shim) = self.adoption.as_ref()?.py_fds.as_ref()?;
        let (pid, stderr) =
            probe_spawn::spawn(source, (lib.as_raw_fd(), shim.as_raw_fd()), self.mask).ok()?;
        Some((pid, stderr, source.load_limit))
    }

    /// A build without `python` never spawns a Python probe.
    #[cfg(not(feature = "python"))]
    pub(super) fn spawn_probe(&self) -> Option<(Pid, OwnedFd, Duration)> {
        None
    }

    /// Ends and forgets the running probe, if any: its answer is no longer wanted. The
    /// probe leads its own process group (`prepare_child`), so the app's helpers go with
    /// it, and `end_probe` reaps it (#516).
    pub(super) fn drop_probe(&mut self) {
        self.end_live_probe();
    }

    /// Ends the running probe's process group and reaps the probe, then forgets the entry,
    /// so its pid is never signalled again (#516). A probe that already exited is only
    /// forgotten: its group is left alone, since its pid was reaped by then.
    pub(super) fn end_live_probe(&mut self) {
        if let Some(probe) = self.probe.take()
            && probe.exited.is_none()
        {
            // The status `end_probe` returns is discarded on purpose: nobody is waiting for
            // this probe's answer any more, so there is no refusal to word from it.
            let _ = blastit_sys::end_probe(probe.pid, Duration::ZERO);
        }
    }

    /// `signal` to the running probe, while it is still alive.
    pub(super) fn signal_probe(&self, signal: Signal) {
        if let Some(probe) = self.probe.as_ref().filter(|probe| probe.exited.is_none()) {
            let _ = blastit_sys::kill(probe.pid, signal);
        }
    }

    /// The stamps of every non-directory file the reload watcher holds: the modules the
    /// zygote imported before the fork, which a probe's import reads again, and whatever
    /// the views reported since. A file the watcher does not hold is not here.
    pub(super) fn snapshot_app(&mut self) -> Vec<(PathBuf, Stamp)> {
        let Some(reload) = self.reload.as_mut() else {
            return Vec::new();
        };
        reload
            .policy()
            .union()
            .iter()
            .filter(|(_, entry)| !entry.is_dir)
            .map(|(path, _)| (path.clone(), stamp(path)))
            .collect()
    }

    /// Moves the probe along: a probe still running when its clock has run out is
    /// killed. Once it has ended, a change since its spawn runs the check again, up to
    /// [`MAX_MOVED_RECHECKS`] times; past that bound the save is refused. Otherwise the
    /// answer decides, through [`Then`].
    pub(super) fn progress_probe(&mut self) {
        let Some(probe) = self.probe.as_mut() else {
            // A save held while a check ran is owed its check now that none runs (#643).
            self.start_pending_app_check();
            return;
        };
        let decided = probe.capture();
        let timed_out = probe.exited.is_none() && probe.deadline.expired();
        if probe.exited.is_none() && !timed_out && decided.is_none() {
            return;
        }
        let app = probe.app();
        let lint = probe.is_lint();
        #[cfg(feature = "node")]
        let node = probe.is_node();
        let Some(LoadProbe {
            pid,
            exited,
            watch,
            limit,
            then,
            checked,
            seen,
            moves,
            ..
        }) = self.probe.take()
        else {
            return;
        };
        // A probe still running at its limit ends with its whole process group, as every
        // probe ends (`end_probe`, #516): a grandchild the import started goes with it.
        if exited.is_none() {
            // The status `end_probe` returns is discarded on purpose: the refusal below quotes
            // the limit that ran out, not an exit, and the probe has no status of its own to
            // quote.
            let _ = blastit_sys::end_probe(pid, Duration::ZERO);
        }
        // The watcher reports a save only after its debounce, so the answer is checked
        // against the disk too: a file whose stamp moved since the spawn was read by a
        // different import than the one this answer describes.
        let moved = seen.iter().any(|(path, before)| stamp(path) != *before)
            || self.cycle_saves() != checked;
        if moved && moves < MAX_MOVED_RECHECKS {
            self.recheck(then, moves + 1);
            return;
        }
        let verdict = if moved {
            // A compile check whose file kept moving says nothing: the next save runs its own.
            if lint {
                Verdict::Proceed
            } else {
                Verdict::Refused(kept_changing(app))
            }
        } else if let Some(verdict) = decided {
            verdict
        } else {
            match (exited, watch) {
                (Some(status), Watch::Python { captured, .. }) => judge(status, &captured),
                // A compile check that ended or hit its limit without an answer is inconclusive.
                #[cfg(feature = "php")]
                (_, Watch::Php(_)) => Verdict::Proceed,
                #[cfg(feature = "node")]
                (Some(_), _) => Verdict::Refused(
                    "the Node app ended the process while it was loading".to_string(),
                ),
                (None, _) => Verdict::Refused(blastit_sys::not_loaded_refusal(app, limit)),
            }
        };
        // A Node check's refusal names its entry, as a boot refusal does.
        #[cfg(feature = "node")]
        let verdict = match verdict {
            Verdict::Refused(sentence) if node => {
                Verdict::Refused(self.named_node_refusal(&sentence, limit))
            }
            verdict => verdict,
        };
        self.decide(then, verdict);
        self.start_pending_app_check();
    }

    /// Acts on a probe's verdict: a drain goes on or is refused, a stop goes ahead or the
    /// cycle is abandoned, a Node save restarts its views or is refused.
    fn decide(&mut self, then: Then, verdict: Verdict) {
        // `DEV_OK` is sent only here, where a check has passed: a save that was never checked
        // leaves the error state as it is (#643).
        match then {
            Then::Drain(pending) => match verdict {
                Verdict::Proceed => {
                    self.dev_ok();
                    self.drain_cycle(*pending);
                }
                Verdict::Refused(sentence) => self.refuse_save(&sentence),
            },
            Then::Stop => match verdict {
                Verdict::Proceed => {
                    self.dev_ok();
                    self.finish_drain();
                }
                Verdict::Refused(sentence) => self.abandon_refused_cycle(&sentence),
            },
            // A compile check is advisory: the reload goes on either way (#643). A file that does
            // not compile also sets the error state, after the publish (#652).
            Then::Lint(save) => match verdict {
                Verdict::Proceed => {
                    self.dev_ok();
                    self.publish_reload(&save.files, save.reason);
                }
                Verdict::Refused(sentence) => {
                    self.publish_reload(&save.files, save.reason);
                    self.refuse_save(&sentence);
                }
            },
            #[cfg(feature = "node")]
            Then::Reload(save) => match verdict {
                Verdict::Proceed => self.publish_checked(*save),
                Verdict::Refused(sentence) => self.refuse_save(&sentence),
            },
        }
    }

    /// Refuses the save a probe checked, and says why. Every warning a probe produces is
    /// built here, so they all end alike, and the scheduler is told the app is broken: its
    /// requests answer an error page until a save that loads (#643).
    pub(super) fn refuse_save(&mut self, sentence: &str) {
        self.dev_error(sentence);
        self.warn(format!("{sentence}{REFUSAL_ENDING}"));
    }
}

impl LoadProbe {
    /// A Python probe that was just spawned, with its clock started.
    pub(super) fn started(
        (pid, stderr, limit): (Pid, OwnedFd, Duration),
        then: Then,
        checked: usize,
        seen: Vec<(PathBuf, Stamp)>,
        moves: u8,
    ) -> Self {
        Self {
            pid,
            exited: None,
            watch: Watch::Python {
                stderr,
                captured: Vec::new(),
            },
            deadline: Deadline::after(limit),
            limit,
            then,
            checked,
            seen,
            moves,
        }
    }

    /// The app this probe loads, as a refusal names it.
    fn app(&self) -> &'static str {
        match self.watch {
            Watch::Python { .. } => "Python app",
            #[cfg(feature = "node")]
            Watch::Node(_) => "Node app",
            #[cfg(feature = "php")]
            Watch::Php(_) => "PHP entry",
        }
    }

    /// Reads what the probe has so far. A Python probe's stderr is kept as its tail and
    /// has no verdict until it ends; a Node probe is polled, and its verdict comes as soon
    /// as the view decides it.
    fn capture(&mut self) -> Option<Verdict> {
        #[cfg(any(feature = "node", feature = "php"))]
        let exited = self.exited;
        match &mut self.watch {
            Watch::Python { stderr, captured } => {
                read_tail(stderr, captured);
                None
            }
            #[cfg(feature = "node")]
            Watch::Node(watch) => match watch.poll(exited) {
                Check::Pending => None,
                Check::Ready => Some(Verdict::Proceed),
                Check::Refused(sentence) => Some(Verdict::Refused(sentence)),
            },
            #[cfg(feature = "php")]
            Watch::Php(watch) => watch.poll(exited).map(|verdict| match verdict {
                LintVerdict::Refused(sentence) => Verdict::Refused(sentence),
                LintVerdict::Compiles | LintVerdict::Inconclusive => Verdict::Proceed,
            }),
        }
    }
}

/// Reads what a Python probe has written so far, keeping the last [`STDERR_CAP`] bytes.
fn read_tail(stderr: &OwnedFd, captured: &mut Vec<u8>) {
    let mut buffer = [0u8; 4096];
    loop {
        match rustix::io::read(stderr.as_fd(), &mut buffer) {
            Ok(0) | Err(Errno::AGAIN) => return,
            Ok(read) => {
                captured.extend_from_slice(&buffer[..read]);
                let excess = captured.len().saturating_sub(STDERR_CAP);
                captured.drain(..excess);
            }
            Err(Errno::INTR) => {}
            Err(_) => return,
        }
    }
}

/// The stamp of `path` now.
pub(super) fn stamp(path: &Path) -> Stamp {
    let meta = std::fs::metadata(path).ok()?;
    Some((
        meta.ino(),
        meta.len(),
        meta.mtime(),
        meta.mtime_nsec(),
        meta.ctime(),
        meta.ctime_nsec(),
    ))
}

/// What a probe that exited with `status` and wrote `captured` on stderr says about the
/// save it checked.
fn judge(status: ExitStatus, captured: &[u8]) -> Verdict {
    match status {
        ExitStatus::Code(0) if last_line(captured).as_deref() == Some(LOADED) => Verdict::Proceed,
        ExitStatus::Code(0) => {
            Verdict::Refused("the Python app ended the process while it was loading".to_string())
        }
        ExitStatus::Code(REFUSED) => {
            Verdict::Refused(last_line(captured).unwrap_or_else(|| SILENT_REFUSAL.to_string()))
        }
        ExitStatus::Signal(signal) => Verdict::Refused(format!(
            "the Python app crashed while loading (killed by signal {signal})"
        )),
        // Exit 1 (the probe could not start the app's import at all) or 127 (the probe did
        // not exec): the probe itself failed, which says nothing about the app. Go on as
        // it always did.
        _ => Verdict::Proceed,
    }
}

/// The last line of `captured` that has text on it: the probe's sentence, or
/// [`LOADED`].
fn last_line(captured: &[u8]) -> Option<String> {
    String::from_utf8_lossy(captured)
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .map(str::to_string)
}
