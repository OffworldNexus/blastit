//! Watcher intake and the debounce window (`docs/design/dev-fanotify-reload.md`
//! §4.2, §4.5): the kernel watcher's seam and adapter, the clock seam, and the
//! policy that turns a burst of changes into one reload.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::io;
use std::os::fd::{BorrowedFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

use blastit_events::ReloadReason;
use blastit_sys::fanotify::{Event, Readout, Watcher};

use super::config::{FLOOR, MAX_WAIT, QUIET, ReloadConfig, is_cached, is_skipped};
use super::reload::{Effect, Unavailable};
use super::report::{Class, Entry, Report, ReportTable};

/// The event bits that make an event a trackable change (§1.6).
///
/// `FAN_MODIFY` is deliberately absent: a write without a close delivers no
/// event from a group created with this mask, and a synthetic one is ignored
/// here (`T2`).
#[must_use]
pub fn trigger_mask() -> u64 {
    libc::FAN_CLOSE_WRITE
        | libc::FAN_MOVED_TO
        | libc::FAN_MOVED_FROM
        | libc::FAN_CREATE
        | libc::FAN_DELETE
}

/// The watcher seam: mark a directory, drain what the kernel queued (§4.2).
///
/// Exactly two operations, so an implementation can be a kernel, a scripted
/// sequence, or a hand-written test double without the policy knowing which.
pub trait ReloadWatcher {
    /// Mark `dir` with the inode mark and the frozen mask.
    ///
    /// # Errors
    ///
    /// Whatever `fanotify_mark`/`name_to_handle_at` reported: the policy's
    /// ladder classifies it from the typed `WatcherError` when one is
    /// carried.
    fn mark_dir(&mut self, dir: &Path) -> io::Result<()>;

    /// Drain the events the kernel has queued.
    ///
    /// # Errors
    ///
    /// `EAGAIN`/`EINTR` are an empty, non-overflow [`Readout`], not an error;
    /// a real failure latches the watcher dead (§4.7).
    fn read(&mut self, out: &mut Vec<Event>) -> io::Result<Readout>;
}

/// The one real watcher: `blastit_sys::fanotify::Watcher` (§4.2).
///
/// A thin adapter, because `blastit-sys` owns the syscall surface and this
/// module owns the trait; the supervisor duplicates [`FanotifyWatcher::fd`]
/// before it boxes this, so the trait keeps its two methods (§4.5).
pub struct FanotifyWatcher {
    inner: Watcher,
}

impl FanotifyWatcher {
    /// Opens the unprivileged file-handle group (`0x0c03`, `O_RDONLY`).
    ///
    /// # Errors
    ///
    /// The failure ladder's errno, as `fanotify_init` reported it.
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            inner: Watcher::new()?,
        })
    }

    /// The group descriptor, for the supervisor's poll duplicate.
    #[must_use]
    pub fn fd(&self) -> BorrowedFd<'_> {
        self.inner.fd()
    }
}

impl ReloadWatcher for FanotifyWatcher {
    fn mark_dir(&mut self, dir: &Path) -> io::Result<()> {
        self.inner.mark_dir(dir)
    }

    fn read(&mut self, out: &mut Vec<Event>) -> io::Result<Readout> {
        self.inner.read(out)
    }
}

/// The one real watcher of a boot, with the poll duplicate it is polled on.
///
/// The duplicate is made here, **before** the watcher is boxed, so there is one
/// place that knows the rule: it must be a `F_DUPFD_CLOEXEC` clone, because a
/// duplicate without that flag would survive the reload `execve` and keep the
/// old group (and its marks) alive until `max_user_groups` ran out (§4.1).
///
/// # Errors
///
/// The ladder's errno from `fanotify_init`, or from the duplicate.
pub fn open() -> io::Result<(FanotifyWatcher, OwnedFd)> {
    let watcher = FanotifyWatcher::new()?;
    let poll = watcher.fd().try_clone_to_owned()?;
    Ok((watcher, poll))
}

/// The clock seam: the only thing the policy reads time from (§4.3).
pub trait Clock {
    /// The instant this observation happens at.
    fn now(&mut self) -> Instant;
}

/// The real clock.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&mut self) -> Instant {
        Instant::now()
    }
}

/// Where the debounce window is (§4.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Nothing has arrived since the last reload.
    Idle,
    /// A change arrived at `first`; the newest one at `last`.
    Armed { first: Instant, last: Instant },
}

/// What one reload asks the supervisor to do (§4.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fire {
    /// The tracked paths that changed, deduplicated and sorted.
    pub files: Vec<PathBuf>,
    /// What changed — the `dev.reload` `reason` word (§4.9).
    pub reason: ReloadReason,
    /// Whether this change needs the reload **cycle** (a fresh interpreter
    /// image) rather than the all-views transaction (§4.6).
    ///
    /// True for the `Blastfile`, for anything the boot imported before the
    /// fork (`pre_fork`) and for an overflow, whose dropped events may have
    /// included the `Blastfile`. The `reason` word says what changed; this says
    /// what init has to do about it.
    cycle: bool,
}

impl Fire {
    /// Whether the supervisor must re-parse and re-exec this image (§4.6).
    #[must_use]
    pub const fn needs_cycle(&self) -> bool {
        self.cycle
    }
}

/// The union, the classes and the debounce window — time injected (§4.5).
#[derive(Debug)]
pub struct Policy {
    cfg: ReloadConfig,
    pub(super) reports: ReportTable,
    phase: Phase,
    /// Paths that changed but have not fired yet.
    changed: BTreeSet<PathBuf>,
    last_fire: Option<Instant>,
    /// Directories this policy has already asked the watcher to mark.
    requested: BTreeSet<PathBuf>,
    overflow: bool,
    dead: bool,
    marking_stopped: bool,
    /// `MAX_MARKS` latched by [`Policy::pending_dirs`], until [`Policy::take_cap_hit`] reads it.
    cap_hit: bool,
    /// Whether a `.py` created or moved into a marked directory is a tracked change (#679). Off
    /// for every boot whose app loaded; [`Policy::watch_new_python_modules`] turns it on.
    new_modules: bool,
}

impl Policy {
    /// A policy whose union already holds the manifest (§4.4).
    #[must_use]
    pub fn new(cfg: ReloadConfig) -> Self {
        let mut reports = ReportTable::new();
        reports.track_manifest(&cfg.manifest);
        Self {
            cfg,
            reports,
            phase: Phase::Idle,
            changed: BTreeSet::new(),
            last_fire: None,
            requested: BTreeSet::new(),
            overflow: false,
            dead: false,
            marking_stopped: false,
            cap_hit: false,
            new_modules: false,
        }
    }

    /// The report table, for the supervisor's `register`/`revoke` calls.
    pub fn reports(&mut self) -> &mut ReportTable {
        &mut self.reports
    }

    /// Seeds the union with the paths the boot itself serves.
    ///
    /// Stage 1 calls this once, after the watcher exists and before the marking
    /// pass: an `entrypoint php` edited before the first request is watched from
    /// boot, exactly as if its worker had already reported it.
    pub fn track_boot_files(&mut self, paths: &[PathBuf], class: Class) {
        self.reports.track_boot_files(paths, class);
    }

    /// Makes a `.py` file created or moved into a marked directory a tracked change (#679).
    ///
    /// Only a first boot whose app did not import asks for this. Its image has no interpreter, so
    /// a fresh image is the only way to serve the app, and the module a fix creates was never
    /// imported: no report or seed holds it, so its save would otherwise be invisible. A boot
    /// whose app loaded never calls this, so its reload set does not change.
    pub fn watch_new_python_modules(&mut self) {
        self.new_modules = true;
    }

    /// The union, read-only.
    #[must_use]
    pub fn union(&self) -> &BTreeMap<PathBuf, Entry> {
        self.reports.union()
    }

    /// The configuration the policy was built with.
    #[must_use]
    pub fn config(&self) -> &ReloadConfig {
        &self.cfg
    }

    /// The directories that still need a mark, drained once (§4.5).
    ///
    /// Empty once [`Policy::stop_marking`] latched `ENOSPC`: existing marks keep
    /// working. Reaching [`ReloadConfig::max_marks`] is the same ladder row, so it
    /// latches here too and is reported once via [`Policy::take_cap_hit`] (`T32`).
    pub fn pending_dirs(&mut self) -> Vec<PathBuf> {
        if self.dead || self.marking_stopped {
            return Vec::new();
        }
        let mut pending = Vec::new();
        for dir in self.reports.dirs_to_mark(&self.cfg.root) {
            if self.requested.contains(&dir) {
                continue;
            }
            if self.requested.len() >= self.cfg.max_marks {
                self.marking_stopped = true;
                self.cap_hit = true;
                break;
            }
            self.requested.insert(dir.clone());
            pending.push(dir);
        }
        pending
    }

    /// Whether the `MAX_MARKS` cap latched since the last call, reported once.
    pub fn take_cap_hit(&mut self) -> bool {
        std::mem::take(&mut self.cap_hit)
    }

    /// The `ENOSPC` latch: stop marking and keep every mark already placed.
    pub fn stop_marking(&mut self) {
        self.marking_stopped = true;
    }

    /// How many directories this policy has asked the watcher to mark.
    ///
    /// The boot line's `N` (`reload: on (N directories)`, §4.7): the marks the
    /// boot placed, not the paths the union holds — several loaded files share
    /// one parent. It never grows once [`Policy::stop_marking`] latched.
    #[must_use]
    pub fn marked_dirs(&self) -> usize {
        self.requested.len()
    }

    /// Whether the watcher latched dead (§4.7).
    #[must_use]
    pub fn is_dead(&self) -> bool {
        self.dead
    }

    /// Whether marking latched off (§4.7).
    #[must_use]
    pub fn marking_stopped(&self) -> bool {
        self.marking_stopped
    }

    /// Latches the watcher dead: the group is gone, so nothing more can fire.
    pub fn kill(&mut self, _why: Unavailable) {
        self.dead = true;
        self.phase = Phase::Idle;
        self.changed.clear();
    }

    /// Applies one datagram and arms the window if it says to (§4.5).
    pub fn on_datagram(&mut self, fd: RawFd, bytes: &[u8], now: Instant) -> Vec<Effect> {
        let max_paths = self.cfg.max_paths;
        let report = self.reports.on_datagram(fd, bytes, max_paths);
        let paths = match self.reports.end_of(fd) {
            Some(end) => self.reports.set_of(end),
            None => Vec::new(),
        };
        self.apply_report(report, &paths, now)
    }

    /// The one entry point for a batch after its datagram was applied (§4.5).
    ///
    /// `paths` is the source's whole set after the batch. A `boot` batch
    /// replaces a set without arming — otherwise the first batch of every
    /// reloaded view would fire the reload it was born from (`T30`). A
    /// `resync` batch arms: the sender lost a datagram, so everything it ever
    /// reported may have changed.
    pub fn apply_report(&mut self, report: Report, paths: &[PathBuf], now: Instant) -> Vec<Effect> {
        match report {
            Report::Dropped(_) => Vec::new(),
            Report::Applied { resync, .. } => {
                if !resync || self.dead {
                    return Vec::new();
                }
                for path in paths {
                    self.note_change(path, now);
                }
                self.tick(now)
            }
        }
    }

    /// Folds one readout's events into the window (§4.5).
    ///
    /// Events under the skip list or a cache directory are dropped before the
    /// union lookup, so a cache write never triggers the reload that rewrites it
    /// (§4.8). An overflow arms the window at once as `overflow`: the changed set
    /// is unknown, so one all-views reload is the only honest answer.
    pub fn observe(&mut self, events: &[Event], readout: Readout, now: Instant) -> Vec<Effect> {
        if self.dead {
            return Vec::new();
        }
        let triggers = trigger_mask();
        for event in events {
            if event.mask & triggers == 0 || event.name.is_empty() {
                continue;
            }
            let joined = event.dir.join(OsStr::from_bytes(&event.name));
            if is_skipped(&self.cfg.root, &joined) || is_cached(&joined, &self.cfg.root) {
                continue;
            }
            if self.reports.union().contains_key(&joined) {
                self.note_change(&joined, now);
            } else if self.new_modules && self.is_new_module(event, &joined) {
                // The fix that creates a module nothing imported is the save the app waits for.
                self.reports
                    .track_boot_files(std::slice::from_ref(&joined), Class::Loaded);
                self.note_change(&joined, now);
            }
        }
        if readout.overflow {
            self.overflow = true;
            self.arm(now);
        }
        self.tick(now)
    }

    /// Whether `event` created or moved a `.py` file into a directory this policy marked (#679).
    fn is_new_module(&self, event: &Event, joined: &Path) -> bool {
        event.mask & (libc::FAN_CREATE | libc::FAN_MOVED_TO) != 0
            && joined.extension() == Some(OsStr::new("py"))
            && self.requested.contains(&event.dir)
    }

    /// Records one changed tracked path and arms the window (§4.5).
    ///
    /// A path that is not in the union is not a tracked change: nothing loaded
    /// it, so no view can be serving an old copy of it.
    pub fn note_change(&mut self, path: &Path, now: Instant) {
        if self.dead || !self.reports.union().contains_key(path) {
            return;
        }
        self.changed.insert(path.to_path_buf());
        self.arm(now);
    }

    /// Moves the window: `first` is pinned by its first change, `last` by the
    /// newest.
    fn arm(&mut self, now: Instant) {
        self.phase = match self.phase {
            Phase::Idle => Phase::Armed {
                first: now,
                last: now,
            },
            Phase::Armed { first, .. } => Phase::Armed { first, last: now },
        };
    }

    /// Fires when the window is due (§4.5).
    pub fn tick(&mut self, now: Instant) -> Vec<Effect> {
        if self.dead {
            return Vec::new();
        }
        let due = match self.phase {
            Phase::Idle => return Vec::new(),
            Phase::Armed { first, last } => self.deadline(first, last),
        };
        if now < due {
            return Vec::new();
        }
        self.fire(now).into_iter().collect()
    }

    /// `max(last_fire + 500 ms, min(last + 50 ms, first + 250 ms))` (§4.5).
    #[must_use]
    pub fn deadline(&self, first: Instant, last: Instant) -> Instant {
        let quiet = last.checked_add(QUIET).unwrap_or(last);
        let hard_max = first.checked_add(MAX_WAIT).unwrap_or(first);
        let mut due = quiet.min(hard_max);
        if let Some(fired) = self.last_fire {
            due = due.max(fired.checked_add(FLOOR).unwrap_or(fired));
        }
        due
    }

    /// The instant this policy next needs a [`Policy::tick`], while armed.
    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        match self.phase {
            Phase::Idle => None,
            Phase::Armed { first, last } => Some(self.deadline(first, last)),
        }
    }

    /// Takes the accumulated set, deduplicated and sorted, and clears it.
    /// `None` when a hot window reached no live holder: nothing to refresh.
    fn fire(&mut self, now: Instant) -> Option<Effect> {
        let files: Vec<PathBuf> = std::mem::take(&mut self.changed).into_iter().collect();
        // Only Vite module-graph files changed: those views refresh in place and
        // nothing restarts (`ADR-0018` point 6). An overflow's set is unknown.
        let hot_only = !self.overflow
            && !files.is_empty()
            && files.iter().all(|path| {
                self.reports
                    .union()
                    .get(path)
                    .is_some_and(|entry| entry.class == Class::Hot)
            });
        if hot_only {
            // A refused notice falls through to the all-views reload. With no live
            // holder left nothing was refreshed: no `hot` line, and `last_fire` stays put.
            let notified = self.reports.notify_hot(&files);
            if !notified.failed {
                self.phase = Phase::Idle;
                if notified.sources.is_empty() {
                    return None;
                }
                self.last_fire = Some(now);
                return Some(Effect::Hot {
                    files,
                    sources: notified.sources,
                });
            }
        }
        let mut class = Class::Loaded;
        // The reason word says what changed (`blastfile` > `preload` > `loaded`);
        // `cycle` says whether the forked heap is stale: the `pre_fork` bit, not the class.
        let mut cycle = self.overflow;
        for path in &files {
            if let Some(entry) = self.reports.union().get(path) {
                class = class.max(entry.class);
                cycle |= entry.pre_fork || entry.class == Class::Blastfile;
            }
        }
        let reason = match self.overflow {
            true => ReloadReason::Overflow,
            false => class.reason(),
        };
        self.overflow = false;
        self.phase = Phase::Idle;
        self.last_fire = Some(now);
        Some(Effect::Reload(Fire {
            files,
            reason,
            cycle,
        }))
    }

    /// The one-shot gap closure after a reload `execve` (§4.6 step 7).
    ///
    /// A union path whose `mtime` lies between `since` and now is observed as a
    /// change, so a save that landed while no watcher existed is not lost; a
    /// future `mtime` cannot re-arm it. One `stat` per path, once.
    pub fn reconcile(&mut self, since: SystemTime, now: Instant) {
        if self.dead {
            return;
        }
        let upper = SystemTime::now();
        let paths: Vec<PathBuf> = self.reports.union().keys().cloned().collect();
        for path in paths {
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            let Ok(mtime) = meta.modified() else {
                continue;
            };
            if mtime >= since && mtime <= upper {
                self.note_change(&path, now);
            }
        }
    }
}
