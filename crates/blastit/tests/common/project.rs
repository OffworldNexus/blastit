//! A temporary project root, shared by every `blastit dev` fixture.

use std::path::PathBuf;

/// The keep-or-remove guard a case's scratch ends with (see `scratch.rs`).
#[path = "scratch.rs"]
pub mod scratch;

/// A temporary project: removed when a case passes, kept (with its files) when
/// the case panics, so the evidence outlives the run.
pub struct Project {
    /// The directory `blastit dev` is started in.
    pub dir: PathBuf,
}

impl Project {
    /// A fresh directory for one case, with no `Blastfile` yet.
    ///
    /// A directory a red case kept under the same tag (a recycled pid) is
    /// replaced. Kept directories are memory on `/dev/shm`: `writable_shm` is
    /// re-evaluated here for every case, so once kept cases eat the free space
    /// the next case falls back to the temporary directory on its own.
    pub fn new(tag: &str) -> Self {
        let dir = scratch_root().join(tag);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("the fixture directory");
        Self { dir }
    }

    /// The absolute path of `relative` inside the project.
    pub fn path(&self, relative: &str) -> PathBuf {
        self.dir.join(relative)
    }

    /// Writes `contents` to `relative`, creating its parent directories.
    pub fn write(&self, relative: &str, contents: impl AsRef<[u8]>) -> PathBuf {
        let path = self.path(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("a fixture parent directory");
        }
        std::fs::write(&path, contents).expect("a fixture file");
        path
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        // The parent is this run's own root, so every sibling belongs to it.
        scratch::release(&self.dir, "");
    }
}

/// The per-run fixture root: `/dev/shm/e2e-<pid>` when `/dev/shm` is usable (see
/// `writable_shm`), otherwise `std::env::temp_dir()/blastit-e2e-<pid>`. The shm
/// segment is shorter so the socket budget below holds on both roots.
///
/// `blastit dev --learn` and `fmt` replace the author's file with an fsync'd
/// write. On a busy shared disk that fsync can block for longer than the harness
/// waits for a stop, so every fixture would fail on disk writeback rather than on
/// the behaviour under test. `/dev/shm` is memory-backed, so those writes never
/// wait on the host's disk.
///
/// The root must stay short: a fixture binds its PostgreSQL socket at
/// `<root>/<tag>/tmp/blastit-check-<uid>-<pid>-<rand>-0/pg/.s.PGSQL.5432`, and a
/// `sun_path` has to stay under `SUN_LEN` (108 bytes, including the trailing NUL).
/// `/tmp/` plus that suffix alone is ~61 bytes, so a fixed multi-segment root such
/// as `/tmp/opencode` leaves no budget once the pid and test tag are appended.
fn scratch_root() -> PathBuf {
    let pid = std::process::id();
    let root = match writable_shm() {
        Some(shm) => shm.join(format!("e2e-{pid}")),
        None => std::env::temp_dir().join(format!("blastit-e2e-{pid}")),
    };
    let len = root.to_string_lossy().len();
    assert!(
        len <= 48,
        "fixture root `{}` is {len} bytes; the deepest socket adds \
         `blastit-check-<uid>-<pid>-<rand>-0/pg/.s.PGSQL.5432` and must stay under SUN_LEN (108)",
        root.display()
    );
    root
}

/// Free bytes `/dev/shm` must offer. Fixtures copy a ~177 MB `blastit` binary into
/// the project, and Docker's default `/dev/shm` is 64 MiB, too small for that.
const MIN_SHM_FREE: u64 = 1 << 30;

/// `/dev/shm` when all of these hold, else `None`, so the fixtures fall back to
/// the temporary directory:
/// - it is a directory this process can write to;
/// - its mount allows exec: the fixtures run binaries and shims copied into the
///   project, and a `noexec` mount (common on hardened hosts and CI images) would
///   fail every case;
/// - it has at least [`MIN_SHM_FREE`] bytes available to this process.
fn writable_shm() -> Option<PathBuf> {
    let shm = PathBuf::from("/dev/shm");
    let is_dir = std::fs::metadata(&shm).is_ok_and(|meta| meta.is_dir());
    let usable = rustix::fs::statvfs(&shm).is_ok_and(|vfs| {
        let roomy = vfs.f_bavail.saturating_mul(vfs.f_frsize) >= MIN_SHM_FREE;
        let exec_ok = !vfs.f_flag.contains(rustix::fs::StatVfsMountFlags::NOEXEC);
        roomy && exec_ok
    });
    let writable = rustix::fs::access(&shm, rustix::fs::Access::WRITE_OK).is_ok();
    (is_dir && usable && writable).then_some(shm)
}
