//! A temporary project root, shared by every `blastit dev` fixture.

use std::path::{Path, PathBuf};

/// The keep-or-remove guard a case's scratch ends with (see `scratch.rs`).
#[path = "scratch.rs"]
pub mod scratch;

/// Directory creation with an explicit mode (see `mkdir.rs`).
#[path = "mkdir.rs"]
#[allow(clippy::duplicate_mod, dead_code)]
mod mkdir;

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
        // Owner-only whatever the umask says: under `umask 002` a plain
        // `create_dir_all` gives `0775`, and the handoff refuses every binary below it.
        mkdir::create_private_dirs(&dir).expect("the fixture directory");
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
            mkdir::create_dirs(parent).expect("a fixture parent directory");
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

/// The per-run fixture root, the first of these that is usable:
/// 1. `/dev/shm/e2e-<pid>` (see `writable_shm`);
/// 2. `e2e-<pid>` under a private directory (see `private_base`): the cargo target
///    directory, then `$XDG_RUNTIME_DIR`;
/// 3. `std::env::temp_dir()/blastit-e2e-<pid>`.
///
/// The handoff refuses a project binary whose path crosses a directory another
/// user could write, except a root-owned sticky one like `/tmp`. A host where
/// `/tmp` is not root-owned (a rootless container, a user namespace) therefore
/// refuses every fixture under it, which is why the shared temporary directory is
/// the last resort and not the first fallback. The names above are short so the
/// socket budget below holds on every root.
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
    let root = match writable_shm().or_else(|| private_base(pid)) {
        Some(base) => base.join(format!("e2e-{pid}")),
        None => std::env::temp_dir().join(format!("blastit-e2e-{pid}")),
    };
    assert!(
        fits_socket_budget(&root),
        "fixture root `{}` is {} bytes; the deepest socket adds \
         `blastit-check-<uid>-<pid>-<rand>-0/pg/.s.PGSQL.5432` and must stay under SUN_LEN (108)",
        root.display(),
        root.to_string_lossy().len()
    );
    root
}

/// The longest fixture root the PostgreSQL socket path can sit under.
const MAX_ROOT_LEN: usize = 48;

fn fits_socket_budget(root: &Path) -> bool {
    root.to_string_lossy().len() <= MAX_ROOT_LEN
}

/// A directory only this user can write, to root the fixtures in when `/dev/shm`
/// is unusable: the cargo target directory (`CARGO_TARGET_TMPDIR`), then
/// `$XDG_RUNTIME_DIR`. A candidate must be a directory on an exec-capable mount
/// that no other user can write, **and** no directory above it may be
/// group- or other-writable: the handoff walks every ancestor of the binary, so a
/// base under a writable ancestor would be refused by the very check the
/// fixtures exist to exercise. That is `blastit::host::protected`, the helper
/// `common/deployment.rs` uses for the same question. It is stricter than the
/// handoff's walk (it also refuses a root-owned sticky `/tmp`), which only ever
/// passes over a candidate. The candidate must also be short enough for
/// `e2e-<pid>` under it to keep the socket budget. The target directory of a
/// deeply nested checkout does not fit and is passed over, which is why there is
/// a second candidate.
fn private_base(pid: u32) -> Option<PathBuf> {
    let candidates = [
        Some(PathBuf::from(env!("CARGO_TARGET_TMPDIR"))),
        std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from),
    ];
    let euid = rustix::process::geteuid().as_raw();
    candidates.into_iter().flatten().find(|base| {
        let private = base.is_dir()
            && blastit::host::facts_of(base)
                .is_ok_and(|facts| blastit::host::protected(&facts, euid).is_ok());
        let exec_ok = rustix::fs::statvfs(base)
            .is_ok_and(|vfs| !vfs.f_flag.contains(rustix::fs::StatVfsMountFlags::NOEXEC));
        let writable = rustix::fs::access(base, rustix::fs::Access::WRITE_OK).is_ok();
        private && exec_ok && writable && fits_socket_budget(&base.join(format!("e2e-{pid}")))
    })
}

/// Free bytes `/dev/shm` must offer. Fixtures copy a ~177 MB `blastit` binary into
/// the project, and Docker's default `/dev/shm` is 64 MiB, too small for that.
const MIN_SHM_FREE: u64 = 1 << 30;

/// `/dev/shm` when all of these hold, else `None`, so the fixtures fall back to
/// the next root (see [`scratch_root`]):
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
