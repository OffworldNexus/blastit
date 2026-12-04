//! The loopback ports the e2e suites hand to a child `blastit`.
//!
//! Every fixture that boots a child on a port takes it here, from one range
//! below the Linux default ephemeral range, which starts at 32768
//! (`ip_local_port_range`). A port is reserved, not just probed. [`free_port`]
//! takes an exclusive `flock(2)` on a file named after the port, in a directory
//! per user under `/tmp`, **before** it runs the bind probe. The lock is kept
//! only when the probe succeeds: a failed probe releases it, and so does a port
//! that another test process of this user already holds. A kept lock lasts until
//! the test process exits, and every other test process of this user skips that
//! port. The kernel drops each lock when its process dies, so a crashed run
//! leaves no stale reservation and needs no cleanup. The lock files are
//! close-on-exec, so a child `blastit` never inherits one: the reservation ends
//! with the test process that took it, not with the child. Test processes of
//! other users do not see these locks; the bind probe is all they share with us.
//!
//! What remains open is a process that takes no reservation, such as a program
//! outside the suites, or a test process of another user, that binds a free
//! port between [`free_port`] returning and the child's `bind`. The boots that
//! retry on `EADDRINUSE` say so where they boot (`e2e_dev`'s `PORT_ATTEMPTS`,
//! `check_cli::dev_serves`); a boot without such a retry is exposed to that race.
//!
//! Within one test binary the cursor is a process-local `AtomicU32`, so
//! concurrent tests never probe the same offset in one lap. Each process starts
//! its cursor at an offset derived from its pid, so two suite runs on one host
//! begin at different points of the range instead of both at the first port.
//! They can still meet further on, and a meeting is a probe that finds the port
//! locked or bound and moves on. Exhaustion is only reported after one full
//! lap: a call gives up once it has probed every port in the range once.

use std::fs::{File, OpenOptions};
use std::io;
use std::net::TcpListener;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use rustix::fs::{FlockOperation, flock};
use rustix::io::Errno;

/// The first port a fixture may take: `28080+`.
const FIRST_PORT: u16 = 28_080;

/// The last port a fixture may take.
const LAST_PORT: u16 = 28_999;

/// How many ports the range holds.
const SPAN: u32 = (LAST_PORT - FIRST_PORT) as u32 + 1;

/// Probes taken so far in this process; `% SPAN` turns one into a port offset.
static CURSOR: AtomicU32 = AtomicU32::new(0);

/// Prefixes an I/O error with the path it concerns, so a panic names the file.
fn named(path: &Path, err: io::Error) -> io::Error {
    io::Error::new(err.kind(), format!("{}: {err}", path.display()))
}

/// The per-user directory the reservation files live in, created if missing. It
/// is fixed rather than `std::env::temp_dir()`, because `TMPDIR` differs between
/// runs and every suite of this user must agree on one lock per port. It must be
/// a real directory owned by this user: a symlink or another owner is an error,
/// never a directory to lock files in.
fn reservation_dir() -> io::Result<PathBuf> {
    let uid = rustix::process::getuid().as_raw();
    let dir = PathBuf::from(format!("/tmp/blastit-e2e-ports-{uid}"));
    std::fs::create_dir_all(&dir).map_err(|err| named(&dir, err))?;
    let meta = std::fs::symlink_metadata(&dir).map_err(|err| named(&dir, err))?;
    if !meta.is_dir() {
        let err = io::Error::other("not a real directory (a symlink is refused)");
        return Err(named(&dir, err));
    }
    if meta.uid() != uid {
        let err = io::Error::other(format!("owned by uid {}, not {uid}", meta.uid()));
        return Err(named(&dir, err));
    }
    Ok(dir)
}

/// Takes the exclusive lock on `port`'s file in `dir`, without waiting.
///
/// `Ok(None)` means another test process of this user holds the lock. Any other
/// failure, whether the file cannot be opened or `flock` itself fails, is an
/// error: it is not a busy port and must not be reported as one.
fn reserve(dir: &Path, port: u16) -> io::Result<Option<File>> {
    let path = dir.join(port.to_string());
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)
        .map_err(|err| named(&path, err))?;
    match flock(&file, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(Some(file)),
        Err(Errno::WOULDBLOCK) => Ok(None),
        Err(err) => Err(named(&path, err.into())),
    }
}

/// A port nothing listens on, and no other test process of this user has
/// reserved, from the range above. The port stays reserved until this process
/// exits.
pub fn free_port() -> u16 {
    let dir = reservation_dir().unwrap_or_else(|err| panic!("cannot reserve test ports: {err}"));
    let start = std::process::id() % SPAN;
    for _ in 0..SPAN {
        let probe = CURSOR.fetch_add(1, Ordering::Relaxed) % SPAN;
        let offset = (start + probe) % SPAN;
        let Ok(port) = u16::try_from(u32::from(FIRST_PORT) + offset) else {
            continue;
        };
        // Lock before probing, so the probe only runs on a port no other test
        // process of this user holds. A failed probe drops `file`, which releases
        // the lock; a successful one keeps it for the rest of the process.
        let file = match reserve(&dir, port) {
            Ok(Some(file)) => file,
            Ok(None) => continue,
            Err(err) => panic!("cannot reserve port {port}: {err}"),
        };
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            std::mem::forget(file);
            return port;
        }
    }
    panic!(
        "no free port in {FIRST_PORT}..={LAST_PORT}: each was bound, or locked by another test \
         process of this user (lock files in {}); stop other `cargo test` runs, or check \
         listeners with `ss -ltnp`",
        dir.display()
    );
}
