//! A temporary project root, shared by every `blastit dev` fixture.

use std::path::{Path, PathBuf};

use blastit_testkit::scratch::Scratch;

/// A temporary project: removed when a case passes, kept (with its files) when
/// the case panics, so the evidence outlives the run.
pub struct Project {
    /// The directory `blastit dev` is started in: `<base>/e2e-<pid>-<tag>`.
    pub dir: PathBuf,
    /// Ends the case when the project drops: removed on a pass, kept on a panic.
    _scratch: Scratch,
}

impl Project {
    /// A fresh directory for one case, with no `Blastfile` yet.
    ///
    /// The directory is `0700` whatever the umask says: under `umask 002` a plain
    /// directory gets `0775`, and the handoff refuses every binary below it. A name
    /// that a kept tree already holds (a recycled pid) gets a numeric suffix, and
    /// the kept tree is left alone.
    pub fn new(tag: &str) -> Self {
        let scratch = Scratch::private(&scratch_base(), "e2e", tag);
        let dir = scratch.path().to_path_buf();
        assert!(
            fits_socket_budget(&dir),
            "fixture directory `{}` is {} bytes, over this uid's socket budget of {} bytes: \
             its PostgreSQL socket path would exceed `sun_path` ({SUN_PATH_MAX} bytes, see max_leaf_len)",
            dir.display(),
            dir.as_os_str().len(),
            max_leaf_len(euid())
        );
        Self {
            dir,
            _scratch: scratch,
        }
    }

    /// The absolute path of `relative` inside the project.
    pub fn path(&self, relative: &str) -> PathBuf {
        self.dir.join(relative)
    }

    /// Writes `contents` to `relative`, creating its parent directories.
    pub fn write(&self, relative: &str, contents: impl AsRef<[u8]>) -> PathBuf {
        let path = self.path(relative);
        if let Some(parent) = path.parent() {
            blastit_testkit::fs::create_dirs(parent).expect("a fixture parent directory");
        }
        std::fs::write(&path, contents).expect("a fixture file");
        path
    }
}

/// The base every case's `e2e-<pid>-<tag>` directory goes under, the first usable of:
/// 1. `/dev/shm` (see `writable_shm`);
/// 2. the cargo target directory, then `$XDG_RUNTIME_DIR` (see `private_base`);
/// 3. `std::env::temp_dir()`.
///
/// The handoff refuses a project binary whose path crosses a directory another
/// user could write, except a root-owned sticky one like `/tmp`. A host where
/// `/tmp` is not root-owned (a rootless container, a user namespace) therefore
/// refuses every fixture under it, which is why the shared temporary directory is
/// the last resort and not the first fallback.
///
/// `blastit dev --learn` and `fmt` replace the author's file with an fsync'd
/// write. On a busy shared disk that fsync can block for longer than the harness
/// waits for a stop, so every fixture would fail on disk writeback rather than on
/// the behaviour under test. `/dev/shm` is memory-backed, so those writes never
/// wait on the host's disk.
fn scratch_base() -> PathBuf {
    writable_shm()
        .or_else(|| private_base(std::process::id()))
        .unwrap_or_else(std::env::temp_dir)
}

/// `sun_path` is 108 bytes with its trailing NUL, so a socket path is at most 107.
const SUN_PATH_MAX: usize = 107;

/// The bytes a PostgreSQL socket path adds below a case's directory, not counting
/// the uid's digits. The socket sits at `<dir>/tmp/blastit-check-<uid>-<pid>-<nanos>-<attempt>/pg/.s.PGSQL.5432`
/// (`session.rs`), and the fixed pieces at their widest are:
///
/// | piece | bytes |
/// |---|---|
/// | `/tmp/blastit-check-` | 19 |
/// | `-` + pid (Linux's `pid_max` ceiling is 4 194 304) | 1 + 7 |
/// | `-` + nanoseconds (`subsec_nanos`, below 10^9) | 1 + 9 |
/// | `-` + attempt (`0..16`) | 1 + 2 |
/// | `/pg/.s.PGSQL.5432` | 17 |
///
/// That is 57, so a directory may be `107 - (57 + digits(uid))` bytes long. The
/// uid is the process's own, so its width is read, not assumed: uid 1000 leaves
/// 46 bytes, and the widest `u32` (10 digits) would leave 40. The suite's own leaves
/// (`/dev/shm/e2e-<7-digit pid>-<tag>`) run to 44 bytes, which is why the width is
/// not fixed at the maximum.
const SOCKET_FIXED_BYTES: usize = 57;

fn euid() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// The longest directory a case may have on this uid, so its PostgreSQL socket
/// path stays under [`SUN_PATH_MAX`] (see [`SOCKET_FIXED_BYTES`]).
fn max_leaf_len(euid: u32) -> usize {
    SUN_PATH_MAX - (SOCKET_FIXED_BYTES + euid.to_string().len())
}

fn fits_socket_budget(dir: &Path) -> bool {
    dir.as_os_str().len() <= max_leaf_len(euid())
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
/// passes over a candidate. The candidate must also leave room for `e2e-<pid>-`
/// under it within the socket budget (see [`max_leaf_len`]). The target directory
/// of a deeply nested checkout does not fit and is passed over, which is why
/// there is a second candidate.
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
        private && exec_ok && writable && fits_socket_budget(&base.join(format!("e2e-{pid}-")))
    })
}

/// Free bytes `/dev/shm` must offer. Fixtures copy a ~177 MB `blastit` binary into
/// the project, and Docker's default `/dev/shm` is 64 MiB, too small for that.
const MIN_SHM_FREE: u64 = 1 << 30;

/// `/dev/shm` when all of these hold, else `None`, so the fixtures fall back to
/// the next base (see [`scratch_base`]):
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
