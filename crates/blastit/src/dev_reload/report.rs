//! The union of tracked paths and the per-source report ends that feed it
//! (`docs/design/dev-fanotify-reload.md` §4.4): one batch in, the batch's
//! refusals out, and one place that decides what a source may name.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use blastit_events::ReloadReason;
use blastit_view::loaded::{Sequence, decode};

use super::config::{MAX_PATH_BYTES, MAX_PATHS, is_skipped};
use super::hot::{Notified, encode_hot_notice};

/// The source of a loaded-file report: `PRELOAD_SOURCE`, or a route index.
pub type Source = u16;

/// Why a path is in the union — and therefore which `reason` word it fires with.
///
/// The variant order is the precedence: `Blastfile` wins over `Preload`, which
/// wins over `Loaded` (§4.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Class {
    /// A module of a Vite view's graph (`ADR-0018` point 6): a change refreshes
    /// the views that hold it, in place, and retires none. It is the lowest class,
    /// so a path any non-hot source also holds fires the all-views reload.
    Hot,
    /// A file a worker or the `preload` phase loaded.
    Loaded,
    /// A file of a module the manifest's `preload` list names.
    Preload,
    /// `./Blastfile` itself.
    Blastfile,
}

impl Class {
    /// The `dev.reload` `reason` word this class fires with (§4.9).
    #[must_use]
    pub fn reason(self) -> ReloadReason {
        match self {
            Class::Hot => ReloadReason::Hot,
            Class::Loaded => ReloadReason::Loaded,
            Class::Preload => ReloadReason::Preload,
            Class::Blastfile => ReloadReason::Blastfile,
        }
    }
}

/// One tracked path: why it is watched, and whether the boot imported it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    /// Which `reason` word its change fires with.
    pub class: Class,
    /// It was imported before the first fork, so the boot heap is stale and its
    /// change takes the reload cycle (§4.6).
    pub pre_fork: bool,
    /// Whether the path is a directory, read from the **one** `stat` the absorb
    /// already makes (§4.4).
    ///
    /// The marking pass must not `stat` the union again: it runs after every
    /// report datagram and every tick, so a second look at each tracked file
    /// would put one syscall per tracked path on the request path.
    pub is_dir: bool,
}

/// What one reported batch meant (§4.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Report {
    /// The batch was applied to its source's set.
    Applied {
        /// This batch replaced the source's set (a fresh worker).
        boot: bool,
        /// The source says "treat everything I reported as changed".
        resync: bool,
        /// How many paths this batch added to the source's set.
        added: usize,
    },
    /// The batch was dropped whole.
    Dropped(Drop),
}

/// Why a datagram — or a path in one — was dropped.
///
/// Dropping a *report* is counted once, never logged per path (§4.10). An event
/// under a skipped or cached path is not a drop at all: it is ignored at the
/// union lookup (§4.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Drop {
    /// The union's path cap was reached (§4.10).
    Cap,
    /// The path does not exist as a file or directory right now.
    Missing,
    /// The path is not UTF-8, so the `files` array could not carry it.
    NotUtf8,
    /// The path is relative; the union is absolute only.
    NotAbsolute,
    /// The path is longer than [`MAX_PATH_BYTES`].
    TooLong,
    /// The datagram could not be decoded, or its `source` is not the one whose
    /// descriptor it arrived on.
    Malformed,
    /// The descriptor is not a registered report end.
    Mismatch,
}

/// What one batch changed in a source's set.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Absorbed {
    /// Paths that were not in the source's set before.
    pub added: usize,
    /// Paths (and, for a dropped datagram, the batch) that were refused.
    pub dropped: Vec<Drop>,
}

/// The identity of one registered report end (§4.4).
///
/// A route owns a pool of workers and each worker has its own end, so the
/// source alone cannot name one. The table hands ids out once and never reuses
/// them: the kernel reuses a closed descriptor's number at once, so an id must
/// never name whichever end later took that number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EndId(u64);

/// The report ends and the union they derive (§4.4).
///
/// Each end belongs to one worker (or the `preload` phase) and holds that
/// worker's own set. Several ends may name the same source — a route's pool —
/// and each keeps its files. The ends are keyed by the descriptor the poll set
/// returns; callers hold the [`EndId`]. A path is in the union once and stays
/// for the boot's life (a mark is never unmapped), so revoking an end drops its
/// *set* without un-tracking files another worker may still serve.
#[derive(Debug, Default)]
pub struct ReportTable {
    ends: HashMap<RawFd, End>,
    /// The descriptor each live end is polled on, by id: kept in step with
    /// `ends` (inserted by `register`, removed by `revoke`).
    fds: HashMap<EndId, RawFd>,
    next_end: u64,
    union: BTreeMap<PathBuf, Entry>,
    truncated: bool,
}

/// One registered report end.
#[derive(Debug)]
struct End {
    id: EndId,
    fd: OwnedFd,
    source: Source,
    class: Class,
    pre_fork: bool,
    seq: Sequence,
    paths: BTreeSet<PathBuf>,
}

impl ReportTable {
    /// An empty table.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers one report end — a view worker's, or the `preload` phase's —
    /// and returns the id that names it.
    ///
    /// Called by the supervisor at `spawn_now`, before the fork, and once at
    /// boot for `PRELOAD_SOURCE`. Every worker keeps its own end: a second
    /// worker of a route must not close the first one's, because that end
    /// would lose its queued datagram and its files with it. Each end is
    /// revoked by its own id when its process is reaped.
    pub fn register(
        &mut self,
        end: OwnedFd,
        source: Source,
        class: Class,
        pre_fork: bool,
    ) -> EndId {
        let id = EndId(self.next_end);
        self.next_end = self.next_end.saturating_add(1);
        let raw = end.as_raw_fd();
        self.ends.insert(
            raw,
            End {
                id,
                fd: end,
                source,
                class,
                pre_fork,
                seq: Sequence::new(),
                paths: BTreeSet::new(),
            },
        );
        self.fds.insert(id, raw);
        id
    }

    /// Closes exactly one report end and forgets its set (§4.4).
    ///
    /// An id whose end is already closed names nothing and does nothing. A
    /// closed report end is revoked in the same wakeup that noticed `POLLHUP`,
    /// so the poll set never spins on a dead peer.
    pub fn revoke(&mut self, end: EndId) {
        if let Some(fd) = self.fds.remove(&end) {
            self.ends.remove(&fd);
        }
    }

    /// The descriptor an end is polled on, while it is registered.
    fn fd_of(&self, end: EndId) -> Option<RawFd> {
        self.fds.get(&end).copied()
    }

    /// The id of the end a descriptor is registered as.
    #[must_use]
    pub fn end_of(&self, fd: RawFd) -> Option<EndId> {
        self.ends.get(&fd).map(|end| end.id)
    }

    /// Writes a hot notice to every view whose set holds one of `files`, naming
    /// the ones it holds (`ADR-0018` point 6). Nothing is sent to a view that holds
    /// none of them.
    ///
    /// The end is a `SOCK_DGRAM` pair, so the supervisor's write reaches the view's
    /// own end. The write is non-blocking: a refused write is reported as
    /// [`Notified::failed`], and the caller reloads every view rather than leave a
    /// view serving code it was not told changed.
    #[must_use]
    pub fn notify_hot(&self, files: &[PathBuf]) -> Notified {
        let mut notified = Notified::default();
        for end in self.ends.values() {
            let held: Vec<PathBuf> = files
                .iter()
                .filter(|file| end.paths.contains(*file))
                .cloned()
                .collect();
            if held.is_empty() {
                continue;
            }
            for chunk in held.chunks(MAX_PATHS) {
                let notice = encode_hot_notice(chunk);
                match rustix::net::send(&end.fd, &notice, rustix::net::SendFlags::DONTWAIT) {
                    Ok(_) => {}
                    Err(_) => notified.failed = true,
                }
            }
            notified.sources.push(end.source);
        }
        // Several workers of one route may hold the file: the route is named once.
        notified.sources.sort_unstable();
        notified.sources.dedup();
        notified
    }

    /// Every live report end's descriptor, for the supervisor's poll set.
    pub fn sources(&self) -> impl Iterator<Item = RawFd> + '_ {
        self.ends.keys().copied()
    }

    /// Reads one datagram from a registered end.
    ///
    /// # Errors
    ///
    /// The socket's error: a peer that closed reads as end-of-file, which is
    /// the supervisor's `revoke`, not a policy decision.
    pub fn recv(&self, fd: RawFd, out: &mut [u8]) -> io::Result<usize> {
        match self.ends.get(&fd) {
            // rustix returns the datagram it filled and the length the kernel
            // reported; a datagram is never truncated here because the buffer is
            // the codec's own bound.
            Some(end) => rustix::net::recv(&end.fd, out, rustix::net::RecvFlags::empty())
                .map(|(filled, _)| filled)
                .map_err(io::Error::from),
            None => Err(io::Error::from_raw_os_error(libc::EBADF)),
        }
    }

    /// The union: every tracked path with the class it fires as (§4.4).
    #[must_use]
    pub fn union(&self) -> &BTreeMap<PathBuf, Entry> {
        &self.union
    }

    /// One end's whole set after the last applied batch.
    #[must_use]
    pub fn set_of(&self, end: EndId) -> Vec<PathBuf> {
        self.fd_of(end)
            .and_then(|fd| self.ends.get(&fd))
            .map(|held| held.paths.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// The directories to mark: every union path's parent, a directory itself,
    /// and the root — minus the skip list (§4.4).
    ///
    /// A framework cache directory *is* returned: it is marked so its events
    /// exist, and dropped later at the lookup (§4.8). Nothing here touches the
    /// filesystem: [`Entry::is_dir`] was decided by the absorb's single `stat`,
    /// because this runs after every report datagram and every tick.
    #[must_use]
    pub fn dirs_to_mark(&self, root: &Path) -> Vec<PathBuf> {
        let mut dirs = BTreeSet::new();
        if !is_skipped(root, root) {
            dirs.insert(root.to_path_buf());
        }
        for (path, entry) in &self.union {
            if is_skipped(root, path) {
                continue;
            }
            if entry.is_dir {
                dirs.insert(path.clone());
            }
            if let Some(parent) = path.parent()
                && !is_skipped(root, parent)
            {
                dirs.insert(parent.to_path_buf());
            }
        }
        dirs.into_iter().collect()
    }

    /// Applies one datagram, keyed by the descriptor it arrived on.
    ///
    /// The descriptor decides the end; the batch's own `source` is a self-check
    /// against that end's source, and a mismatch drops the datagram, so a view
    /// can only ever speak as itself (§4.4, `S2`).
    pub fn on_datagram(&mut self, fd: RawFd, bytes: &[u8], max_paths: usize) -> Report {
        let Some(end) = self.ends.get(&fd) else {
            return Report::Dropped(Drop::Mismatch);
        };
        let id = end.id;
        let source = end.source;
        let pre_fork = end.pre_fork;
        let batch = match decode(bytes) {
            Ok(batch) => batch,
            Err(_) => return Report::Dropped(Drop::Malformed),
        };
        if batch.source != source {
            return Report::Dropped(Drop::Mismatch);
        }
        // A hot batch says so per datagram, so one view's cold files and its
        // module graph travel on the same socket and keep their own classes.
        let class = if batch.hot { Class::Hot } else { end.class };
        let step = match self.ends.get_mut(&fd) {
            Some(end) => end.seq.accept(&batch),
            None => return Report::Dropped(Drop::Mismatch),
        };
        let paths: Vec<PathBuf> = batch.paths.iter().map(PathBuf::from).collect();
        let absorbed = self.absorb(id, class, pre_fork, &paths, step.rebuilds(), max_paths);
        Report::Applied {
            boot: step.boot,
            resync: step.resync,
            added: absorbed.added,
        }
    }

    /// Adds `paths` to one end's set (replacing it when `replace`) and to the
    /// union.
    ///
    /// A path that is relative, non-UTF-8, too long, missing, or past the
    /// union's cap is refused once and never marked (`T11`, `T32`).
    pub fn absorb(
        &mut self,
        end: EndId,
        class: Class,
        pre_fork: bool,
        paths: &[PathBuf],
        replace: bool,
        max_paths: usize,
    ) -> Absorbed {
        let mut absorbed = Absorbed::default();
        let Some(raw) = self.fd_of(end) else {
            absorbed.dropped.push(Drop::Mismatch);
            return absorbed;
        };
        if replace && let Some(end) = self.ends.get_mut(&raw) {
            end.paths.clear();
        }
        for path in paths {
            let is_dir = match self.path_refusal(path, max_paths) {
                Ok(is_dir) => is_dir,
                Err(drop) => {
                    absorbed.dropped.push(drop);
                    continue;
                }
            };
            let fresh = match self.ends.get_mut(&raw) {
                Some(end) => end.paths.insert(path.clone()),
                None => false,
            };
            if fresh {
                absorbed.added += 1;
            }
            let entry = self.union.entry(path.clone()).or_insert(Entry {
                class,
                pre_fork,
                is_dir,
            });
            entry.class = entry.class.max(class);
            entry.pre_fork |= pre_fork;
            entry.is_dir = is_dir;
        }
        absorbed
    }

    /// Whether `path` may enter the union, and why not (§4.4, §4.10).
    ///
    /// On success, whether it is a directory — the one `stat` this path ever
    /// gets, kept in [`Entry::is_dir`] so the marking pass never repeats it.
    fn path_refusal(&mut self, path: &Path, max_paths: usize) -> Result<bool, Drop> {
        if !path.is_absolute() {
            return Err(Drop::NotAbsolute);
        }
        let bytes = path.as_os_str().as_bytes();
        if bytes.len() > MAX_PATH_BYTES {
            return Err(Drop::TooLong);
        }
        if std::str::from_utf8(bytes).is_err() {
            return Err(Drop::NotUtf8);
        }
        let Ok(meta) = std::fs::symlink_metadata(path) else {
            return Err(Drop::Missing);
        };
        match self.union.contains_key(path) {
            true => Ok(meta.is_dir()),
            false if self.union.len() >= max_paths => {
                self.truncated = true;
                Err(Drop::Cap)
            }
            false => Ok(meta.is_dir()),
        }
    }

    /// Seeds the union with the manifest: always present, always `Blastfile`
    /// (§4.4).
    pub fn track_manifest(&mut self, manifest: &Path) {
        self.union.insert(
            manifest.to_path_buf(),
            Entry {
                class: Class::Blastfile,
                pre_fork: true,
                is_dir: false,
            },
        );
    }

    /// Seeds the union with paths the **boot** already serves, before any
    /// worker has reported.
    ///
    /// A view's first report is its `boot` batch, and that batch is what puts
    /// its files in the union — so an app whose front controller is edited
    /// before the first request was not watched at all, and the save was lost
    /// until something else armed the window. The one caller is stage 1 on a
    /// `dev` boot with reload on: it hands over every `entrypoint php` and the
    /// application root of each PHP slot, which are exactly the paths a PHP
    /// worker would report one request later.
    ///
    /// `pre_fork`: `false` for a PHP file (no view's heap holds it, so it is the all-views
    /// transaction), `true` for a Python app module of a broken replacement (#544), which the
    /// cycle imports again. A path that does not stat is skipped: a boot never invents a file.
    pub fn track_boot_files(&mut self, paths: &[PathBuf], class: Class, pre_fork: bool) {
        for path in paths {
            let Ok(metadata) = std::fs::metadata(path) else {
                continue;
            };
            let is_dir = metadata.is_dir();
            if !is_dir && !metadata.is_file() {
                continue;
            }
            self.union.entry(path.clone()).or_insert(Entry {
                class,
                pre_fork,
                is_dir,
            });
        }
    }
}

/// Creates one report socketpair: both ends `SOCK_DGRAM`, both non-blocking
/// (§4.4, §4.6).
///
/// Neither side may ever block: a worker reporting must not wait for the
/// supervisor, and a supervisor draining a level-triggered poll set must not
/// wait for a worker. `CLOEXEC` is the std pair's default; the read end is what
/// is made non-blocking here, and the write end's own [`blastit_view::Reporter`]
/// enforces the same on the view side.
///
/// # Errors
///
/// The `socketpair` errno, or the `fcntl` that clears blocking.
pub fn report_socket() -> std::io::Result<(
    std::os::unix::net::UnixDatagram,
    std::os::unix::net::UnixDatagram,
)> {
    let (read, write) = std::os::unix::net::UnixDatagram::pair()?;
    read.set_nonblocking(true)?;
    write.set_nonblocking(true)?;
    Ok((read, write))
}
