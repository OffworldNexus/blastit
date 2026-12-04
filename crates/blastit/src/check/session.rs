//! This run's private runtime root, and the descriptor helpers it shares.
//!
//! Everything `check` writes lives under one `0700` directory under `$TMPDIR`:
//! the observation file the gate appends to, the one-shot Django handshake
//! (real proxy inputs), and the `pg` socket directory `swapped_env` renders. It
//! is removed when [`CheckRoot`] is dropped, so a run leaves nothing behind on
//! any path out.
//!
//! The postgres sockets are `AF_UNIX` paths, which the kernel limits to
//! [`SUN_PATH_MAX`] bytes. When `<root>/pg` would be too deep for the longest
//! socket name, only the socket directory moves: it is made under `/tmp` as a
//! short private `0700` directory and removed with the root. The root itself,
//! and everything else in it, stays under `$TMPDIR`.

use std::os::fd::{OwnedFd, RawFd};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use super::error::ObsError;

/// The longest `AF_UNIX` path the kernel accepts, its trailing NUL excluded
/// (`sun_path` is 108 bytes).
const SUN_PATH_MAX: usize = 107;

/// Where the socket directory goes when `<root>/pg` is too deep for a socket.
const SHORT_BASE: &str = "/tmp";

/// The socket file name for `port`, the one name libpq looks for. Every postgres
/// socket `check` binds is named here, so the longest one can be measured once.
pub(super) fn socket_name(port: u16) -> String {
    format!(".s.PGSQL.{port}")
}

/// This run's private `0700` runtime root, removed when it is dropped, and the
/// short socket directory beside it when `$TMPDIR` was too deep for one.
pub struct CheckRoot {
    path: PathBuf,
    socket_dir: Option<PathBuf>,
}

impl CheckRoot {
    /// Creates `$TMPDIR/blastit-check-<uid>-<pid>-<nonce>`, `0700`, owned by
    /// this uid.
    pub fn create() -> Result<Self, String> {
        let uid = rustix::process::geteuid().as_raw();
        let base = std::env::temp_dir();
        let mut last = None;
        for attempt in 0..16u32 {
            let name = format!(
                "blastit-check-{uid}-{}-{}-{attempt}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|elapsed| elapsed.subsec_nanos())
                    .unwrap_or(0)
            );
            let path = base.join(name);
            match rustix::fs::mkdir(&path, rustix::fs::Mode::from_bits_truncate(0o700)) {
                Ok(()) => {
                    verify_private(&path, uid)?;
                    return Ok(Self {
                        path,
                        socket_dir: None,
                    });
                }
                Err(error) => last = Some(error),
            }
        }
        Err(format!(
            "{}: could not create a private runtime directory: {}",
            base.display(),
            last.map(|error| error.to_string()).unwrap_or_default()
        ))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Creates and returns `<root>/pg`, the socket directory `swapped_env`
    /// renders. When a socket below it would be too long for `AF_UNIX`, a short
    /// private directory under `/tmp` is returned instead, and the root removes
    /// it on drop.
    pub fn postgres_dir(&mut self) -> Result<PathBuf, String> {
        let uid = rustix::process::geteuid().as_raw();
        let dir = self.path.join("pg");
        if socket_fits(&dir) {
            rustix::fs::mkdir(&dir, rustix::fs::Mode::from_bits_truncate(0o700))
                .map_err(|error| format!("{}: {error}", dir.display()))?;
            verify_private(&dir, uid)?;
            return Ok(dir);
        }
        let short = make_socket_dir(uid)?;
        self.socket_dir = Some(short.clone());
        verify_private(&short, uid)?;
        Ok(short)
    }
}

impl Drop for CheckRoot {
    fn drop(&mut self) {
        remove_owned_dir(&self.path);
        if let Some(socket_dir) = &self.socket_dir {
            remove_owned_dir(socket_dir);
        }
    }
}

/// Whether a socket named for the highest port fits below `dir` in an `AF_UNIX`
/// path.
fn socket_fits(dir: &Path) -> bool {
    dir.join(socket_name(u16::MAX)).as_os_str().len() <= SUN_PATH_MAX
}

/// Makes a fresh directory `/tmp/blastit-pg-<uid>-<pid>-<nanos>-<attempt>`,
/// `0700`, and returns its path. The caller verifies it and owns its removal.
fn make_socket_dir(uid: u32) -> Result<PathBuf, String> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.subsec_nanos())
        .unwrap_or(0);
    let base = Path::new(SHORT_BASE);
    let mut last = None;
    for attempt in 0..16u32 {
        let path = base.join(format!(
            "blastit-pg-{uid}-{}-{nanos}-{attempt}",
            std::process::id()
        ));
        match rustix::fs::mkdir(&path, rustix::fs::Mode::from_bits_truncate(0o700)) {
            Ok(()) => return Ok(path),
            Err(error) => last = Some(error),
        }
    }
    Err(format!(
        "{SHORT_BASE}: could not create a private socket directory: {}",
        last.map(|error| error.to_string()).unwrap_or_default()
    ))
}

/// Removes `path` when it is still a directory owned by this uid, so a path
/// swapped for a symlink or for someone else's directory is never followed.
fn remove_owned_dir(path: &Path) {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return;
    };
    if !metadata.file_type().is_dir() || metadata.uid() != rustix::process::geteuid().as_raw() {
        return;
    }
    let _ = std::fs::remove_dir_all(path);
}

/// Checks that `path` is a `0700` directory owned by `uid`.
fn verify_private(path: &Path, uid: u32) -> Result<(), String> {
    let metadata =
        std::fs::symlink_metadata(path).map_err(|error| format!("{}: {error}", path.display()))?;
    if !metadata.file_type().is_dir() || metadata.uid() != uid {
        return Err(format!(
            "{}: not a directory owned by uid {uid}",
            path.display()
        ));
    }
    if metadata.permissions().mode() & 0o777 != 0o700 {
        return Err(format!("{}: is not 0700", path.display()));
    }
    Ok(())
}

/// Names the file an observation line came from (`T2-M11`).
pub fn observation_error(runtime: &CheckRoot, error: ObsError) -> String {
    let http = runtime.path().join("http_obs.jsonl");
    match error {
        ObsError::Malformed { file, line, reason } => format!("{file}: line {line}: {reason}"),
        other => {
            let hint = if http.is_file() {
                format!(" (the file this run's gate wrote is {})", http.display())
            } else {
                String::new()
            };
            format!("{other}{hint}")
        }
    }
}

/// A socketpair, with a one-line error naming the channel.
pub fn socketpair(channel: &str) -> Result<(OwnedFd, OwnedFd), String> {
    let (a, b) = UnixStream::pair().map_err(|error| format!("{channel}: {error}"))?;
    Ok((OwnedFd::from(a), OwnedFd::from(b)))
}

/// Clears `FD_CLOEXEC` so the child inherits `fd` across its `execve`.
pub fn clear_cloexec(fd: RawFd) -> Result<(), String> {
    // SAFETY: `fd` is one of this run's own descriptors and this is the only
    // place that changes its flags.
    let borrowed = unsafe { std::os::fd::BorrowedFd::borrow_raw(fd) };
    rustix::io::fcntl_setfd(borrowed, rustix::io::FdFlags::empty())
        .map_err(|error| format!("descriptor {fd}: {error}"))
}

/// A duplicate of stderr, for a child whose stdout must not be stdout.
pub fn stdio_stderr() -> Result<Stdio, String> {
    let duplicated = rustix::io::dup(std::io::stderr())
        .map_err(|error| format!("duplicating stderr: {error}"))?;
    Ok(Stdio::from(duplicated))
}
