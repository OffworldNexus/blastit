//! The live-reload object a boot owns, and the values its policy reports
//! (`docs/design/dev-fanotify-reload.md` §4.5–§4.7): marking, the watcher's
//! death, and the effects the supervisor turns into events and `Ctl::Reload`.

use std::io;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::time::Instant;

use blastit_events::PermissionCause;
use blastit_sys::fanotify::WatcherError;
use rustix::event::PollFlags;

use super::cause::{Facts, decide};
use super::config::ReloadConfig;
use super::report::EndId;
use super::watch::{Clock, Fire, Policy, ReloadWatcher};

/// Why live reload cannot run here, in the terms the ladder and the event use
/// (§4.7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unavailable {
    /// The errno the failing syscall reported.
    pub errno: i32,
    /// The filesystem type, or `"unknown"`.
    pub filesystem: String,
    /// Why an `EPERM` happened, when this process's own state shows it
    /// ([`Unavailable::with_permission_cause`]). `None` for every other errno.
    pub cause: Option<PermissionCause>,
}

impl Unavailable {
    /// Classifies a watcher failure, with no cause read yet.
    ///
    /// The typed [`WatcherError`] is the classification, never
    /// `io::Error::raw_os_error` — it is `None` on the errors this module
    /// returns, and reading it would lose the errno the ladder printed.
    #[must_use]
    pub fn of(err: &io::Error, filesystem: &str) -> Self {
        Self {
            errno: errno_of(err),
            filesystem: filesystem.to_string(),
            cause: None,
        }
    }

    /// Names the cause of an `EPERM` from the facts the boot read at the failure
    /// ([`super::read_facts`]). Pure: no I/O happens here.
    ///
    /// Any other errno comes back unchanged: the cause is a statement about
    /// `fanotify_init` refusing the process, and nothing else.
    #[must_use]
    pub fn with_permission_cause(mut self, facts: Facts) -> Self {
        if self.errno == libc::EPERM {
            self.cause = decide(facts);
        }
        self
    }

    /// The symbolic errno the event carries: the ladder's names, else
    /// `E<number>` (§4.7).
    #[must_use]
    pub fn errno_name(&self) -> String {
        errno_symbol(self.errno)
    }
}

/// The errno behind a watcher failure, typed first (§4.2).
fn errno_of(err: &io::Error) -> i32 {
    match WatcherError::of(err) {
        Some(typed) => typed.errno(),
        None => err.raw_os_error().unwrap_or(libc::EIO),
    }
}

/// The symbolic errno a log line spells (§4.7).
#[must_use]
pub fn errno_symbol(errno: i32) -> String {
    match errno {
        libc::ENOSYS => "ENOSYS".to_string(),
        libc::EPERM => "EPERM".to_string(),
        libc::EINVAL => "EINVAL".to_string(),
        libc::EOPNOTSUPP => "EOPNOTSUPP".to_string(),
        libc::ENOSPC => "ENOSPC".to_string(),
        libc::EMFILE => "EMFILE".to_string(),
        libc::EIO => "EIO".to_string(),
        other => format!("E{other}"),
    }
}

/// What one policy step produced (§4.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// One reload of every view, for these files and this reason.
    Reload(Fire),
    /// Changed Vite module-graph files only (`ADR-0018` point 6), and every view
    /// that holds them was sent a notice: `sources` are those views. No view
    /// restarts. A cold file, the `Blastfile`, or a refused notice is a
    /// [`Effect::Reload`] instead.
    Hot {
        /// The changed paths.
        files: Vec<std::path::PathBuf>,
        /// The sources that were notified.
        sources: Vec<super::Source>,
    },
    /// Marking ran out of room: the `ENOSPC` row of the ladder (§4.7).
    ///
    /// It is one `dev.reload.unavailable` and the boot keeps serving: the marks
    /// already placed keep watching, and nothing new is asked for. A boot emits
    /// it in place of the boot line; a running boot emits it after a fire (so
    /// one wakeup may carry a `Reload` and this).
    Unavailable(Unavailable),
    /// A running watcher died: one warning, and no retry (§4.7).
    Stopped(Unavailable),
}

/// How many datagrams one wakeup absorbs from one report end before the
/// watcher's events are read (see [`Reload::drain_reports`]).
const DRAIN_BATCHES: usize = 64;

/// What reading one report end found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Read {
    /// A datagram was consumed.
    Batch,
    /// Nothing is queued.
    Empty,
    /// The end is gone.
    Gone,
}

/// What marking the pending directories did (§4.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MarkOutcome {
    /// Every pending directory is marked.
    Marked,
    /// No marks are left — `ENOSPC`, or the `MAX_MARKS` cap: the marks already
    /// placed keep working, and nothing new is asked for (§4.7, `T32`).
    Exhausted(Unavailable),
    /// A mark failed for another reason: the watcher is dead.
    Dead(Unavailable),
}

/// The policy, its watcher and its poll duplicate: what the supervisor owns.
///
/// One watcher per boot image, one poll duplicate, one policy. The duplicate is
/// made by the supervisor with `F_DUPFD_CLOEXEC` before the box goes in (§4.1),
/// so the group and its clone die with the image and two groups are never open
/// at once.
pub struct Reload {
    watcher: Box<dyn ReloadWatcher>,
    poll: OwnedFd,
    policy: Policy,
    clock: Box<dyn Clock>,
    /// An `ENOSPC` (or `MAX_MARKS`) latch the boot has not reported yet: the
    /// ladder's one `dev.reload.unavailable`, taken by the boot's caller.
    latch: Option<Unavailable>,
}

impl Reload {
    /// Marks the boot union and returns the watcher, or the ladder's one value.
    ///
    /// `ENOSPC` (and the `MAX_MARKS` cap that is the same row) still boots: the
    /// marks already placed keep watching. The one warning it owes is not
    /// dropped, though — it is kept for [`Reload::take_latch`], so the caller
    /// emits it exactly once instead of printing `reload: on` over a policy
    /// that can no longer mark anything.
    ///
    /// # Errors
    ///
    /// [`Unavailable`] naming the errno and the filesystem: the supervisor
    /// turns it into exactly one `dev.reload.unavailable` and serves without
    /// reload. There is no retry (§4.7).
    pub fn boot(
        cfg: ReloadConfig,
        watcher: Box<dyn ReloadWatcher>,
        poll: OwnedFd,
        clock: Box<dyn Clock>,
    ) -> Result<Self, Unavailable> {
        let mut reload = Self {
            watcher,
            poll,
            policy: Policy::new(cfg),
            clock,
            latch: None,
        };
        match reload.sync_marks() {
            MarkOutcome::Marked => Ok(reload),
            MarkOutcome::Exhausted(why) => {
                reload.latch = Some(why);
                Ok(reload)
            }
            MarkOutcome::Dead(why) => Err(why),
        }
    }

    /// The marking warning this boot owes, once.
    ///
    /// `Some` for the `ENOSPC`/`MAX_MARKS` row of the ladder (§4.7, `T32`): the
    /// caller emits one `dev.reload.unavailable` and skips the boot line. Every
    /// later call returns `None` — a running boot reports a new latch through
    /// [`Effect::Unavailable`] instead.
    pub fn take_latch(&mut self) -> Option<Unavailable> {
        self.latch.take()
    }

    /// Whether the watcher latched dead (§4.7).
    #[must_use]
    pub fn is_dead(&self) -> bool {
        self.policy.is_dead()
    }

    /// Whether marking latched off: `ENOSPC` or the `MAX_MARKS` cap.
    #[must_use]
    pub fn marking_stopped(&self) -> bool {
        self.policy.marking_stopped()
    }

    /// The policy, for the supervisor's report registration.
    pub fn policy(&mut self) -> &mut Policy {
        &mut self.policy
    }

    /// The clock's current instant.
    pub fn now(&mut self) -> Instant {
        self.clock.now()
    }

    /// The descriptors this reload owns: the poll duplicate first, then every
    /// live report end (§4.5).
    ///
    /// Appends to the caller's vector and returns how many entries it added, so
    /// a ready flag maps back to the descriptor the supervisor polled.
    pub fn poll_fds(&mut self, out: &mut Vec<RawFd>) -> usize {
        let before = out.len();
        out.push(self.poll.as_raw_fd());
        for fd in self.policy.reports.sources() {
            out.push(fd);
        }
        out.len() - before
    }

    /// Handles one ready descriptor (§4.5).
    ///
    /// The descriptor decides whether this is the watcher's poll duplicate or
    /// one view's report end. `flags` is what the supervisor's `poll` reported
    /// for it, because a report end can die in ways its `read` cannot show: an
    /// `AF_UNIX` `SOCK_DGRAM` end whose writer exited reports **no** hangup, no
    /// readability and no zero-length read on Linux (only stream and seqpacket
    /// peers are shut down when their peer is released), so the reap path's
    /// [`Policy::reports`] revoke is what removes a dead view's end in practice.
    /// A hangup or an error, when a transport does report one, is handled here
    /// in the same wakeup — otherwise the descriptor stays level-triggered and
    /// the loop spins on it forever.
    ///
    /// A zero-length read is an **empty batch**, not the peer's end: nothing is
    /// loaded, so nothing is revoked. `EAGAIN` is the idle race that costs
    /// nothing, not a death.
    pub fn on_fd(&mut self, fd: RawFd, flags: PollFlags, now: Instant) -> Vec<Effect> {
        if fd == self.poll.as_raw_fd() {
            return self.on_watcher(now);
        }
        let hung_up = flags.intersects(PollFlags::HUP | PollFlags::ERR);
        let (mut effects, read) = self.read_report(fd, now);
        if read == Read::Gone || hung_up {
            self.revoke(self.policy.reports.end_of(fd));
        }
        // A batch may have added paths, and a new union path needs its parent
        // marked before any event for it could matter (§4.4).
        self.fold_marks(&mut effects);
        effects
    }

    /// Reads one datagram from a report end: the window's effects, and what the
    /// read says about the end.
    fn read_report(&mut self, fd: RawFd, now: Instant) -> (Vec<Effect>, Read) {
        let mut buffer = [0u8; blastit_view::loaded::MAX_BATCH_BYTES];
        match self.policy.reports.recv(fd, &mut buffer) {
            // A zero-length datagram is an empty batch, and it was consumed.
            Ok(0) => (Vec::new(), Read::Batch),
            Ok(read) => (
                self.policy.on_datagram(fd, &buffer[..read], now),
                Read::Batch,
            ),
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => (Vec::new(), Read::Empty),
            // A read that fails outright is the descriptor going away.
            Err(_) => (Vec::new(), Read::Gone),
        }
    }

    /// Absorbs every report already queued into the union.
    ///
    /// [`Reload::on_watcher`] calls this **after** it has read the watcher's
    /// events and **before** it judges them. A report datagram sent before a
    /// save was queued before that save's event, so it is queued by the time
    /// the watcher was read and this drain absorbs it first: the save then
    /// finds its file in the union (bug #325). This guarantees a report sent
    /// before the save is judged first. It does not cover a save that lands in
    /// the gap after a worker's response is on the wire and before that worker
    /// sends its report, which the next wakeup's events cannot undo.
    fn drain_reports(&mut self, now: Instant) -> Vec<Effect> {
        let mut effects = Vec::new();
        let ends: Vec<RawFd> = self.policy.reports.sources().collect();
        for fd in ends {
            // The bound keeps a view that floods its end from holding the loop.
            for _ in 0..DRAIN_BATCHES {
                let (more, read) = self.read_report(fd, now);
                effects.extend(more);
                match read {
                    Read::Batch => {}
                    Read::Empty => break,
                    Read::Gone => {
                        self.revoke(self.policy.reports.end_of(fd));
                        break;
                    }
                }
            }
        }
        self.fold_marks(&mut effects);
        effects
    }

    /// Closes one report end after its peer went away, and only that end (§4.4).
    fn revoke(&mut self, end: Option<EndId>) {
        if let Some(end) = end {
            self.policy.reports().revoke(end);
        }
    }

    /// Drains the kernel's queue once (§4.5).
    ///
    /// The order is the guarantee: read the watcher into a snapshot, drain the
    /// reports, then judge the snapshot (see [`Reload::drain_reports`]). A read
    /// failure still drains first and then reports `Stopped`, keeping the
    /// drain's effects. If the drain's marking pass latched the watcher dead,
    /// its `Stopped` is the only one and the snapshot is not judged.
    fn on_watcher(&mut self, now: Instant) -> Vec<Effect> {
        if self.policy.is_dead() {
            return Vec::new();
        }
        let mut events = Vec::new();
        let readout = self.watcher.read(&mut events);
        let mut effects = self.drain_reports(now);
        if self.policy.is_dead() {
            return effects;
        }
        match readout {
            Ok(readout) => {
                let mut observed = self.policy.observe(&events, readout, now);
                self.fold_marks(&mut observed);
                effects.extend(observed);
            }
            Err(err) => {
                let why = Unavailable::of(&err, &self.policy.config().filesystem);
                self.policy.kill(why.clone());
                effects.push(Effect::Stopped(why));
            }
        }
        effects
    }

    /// The deadline tick: fires the window when it is due (§4.5).
    pub fn tick(&mut self, now: Instant) -> Vec<Effect> {
        let mut effects = self.policy.tick(now);
        self.fold_marks(&mut effects);
        effects
    }

    /// Marks every pending directory (§4.5).
    ///
    /// `ENOSPC` is "stop marking, keep the marks": one `Exhausted` and no
    /// retry, because the latch means nothing is ever asked for again. The
    /// `MAX_MARKS` cap is the same row of the ladder (`T32`) and reports the
    /// same way. Any other errno is the watcher's death, reported once by the
    /// caller.
    pub fn sync_marks(&mut self) -> MarkOutcome {
        // A dead watcher has no marks to make and owes no further warning: its
        // one report was the `Effect::Stopped` that killed it (§4.7).
        if self.policy.is_dead() {
            return MarkOutcome::Marked;
        }
        for dir in self.policy.pending_dirs() {
            match self.watcher.mark_dir(&dir) {
                Ok(()) => {}
                Err(err) if errno_of(&err) == libc::ENOSPC => {
                    self.policy.stop_marking();
                    return MarkOutcome::Exhausted(Unavailable::of(
                        &err,
                        &self.policy.config().filesystem,
                    ));
                }
                Err(err) => {
                    let why = Unavailable::of(&err, &self.policy.config().filesystem);
                    self.policy.kill(why.clone());
                    return MarkOutcome::Dead(why);
                }
            }
        }
        // The cap latched while `pending_dirs` was building the list: the marks
        // it did return are placed, and the row still owes its one warning.
        if self.policy.take_cap_hit() {
            return MarkOutcome::Exhausted(self.exhausted());
        }
        MarkOutcome::Marked
    }

    /// The `ENOSPC` row's value: the cap has no errno of its own, and the ladder
    /// spells "no marks left" exactly this way (§4.7, `T32`).
    fn exhausted(&self) -> Unavailable {
        Unavailable {
            errno: libc::ENOSPC,
            filesystem: self.policy.config().filesystem.clone(),
            cause: None,
        }
    }

    /// The instant the supervisor next has to wake up, while the window is
    /// armed (§4.5).
    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        self.policy.next_deadline()
    }

    /// How many directories the boot marked (§4.7's boot line).
    #[must_use]
    pub fn marked_dirs(&self) -> usize {
        self.policy.marked_dirs()
    }

    /// Turns a failed marking pass into its effect, after a batch (§4.5).
    ///
    /// `Dead` stops the watcher (`Effect::Stopped`); `Exhausted` is the
    /// `ENOSPC` row, which keeps serving and keeps the marks, so it is the
    /// ladder's one `dev.reload.unavailable` (`Effect::Unavailable`). A wakeup
    /// can therefore carry a `Reload` and an `Unavailable` together — the
    /// design's "bounded to two".
    fn fold_marks(&mut self, effects: &mut Vec<Effect>) {
        match self.sync_marks() {
            MarkOutcome::Marked => {}
            MarkOutcome::Exhausted(why) => effects.push(Effect::Unavailable(why)),
            MarkOutcome::Dead(why) => effects.push(Effect::Stopped(why)),
        }
    }
}
