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
//! port between [`free_port`] returning and the child's `bind`. Every serving
//! boot retries on a fresh port when it lost that race (`EADDRINUSE`): it goes
//! through [`boot_on_free_port`], or through [`boot_on_ports`] with a chooser
//! of its own, and any other failure fails the test at once. The node, dev and
//! prod-refusal suites, `check_cli::dev_serves`, `e2e_cli`, `e2e_fair_queue`,
//! `e2e_body_framing`, `e2e_reload_queue` and `common/deployment` all boot this
//! way, and so does `common/node_boot.rs`'s `Boot` (the `e2e_node_ws` legs). A test
//! that must bind the port itself, to hold it busy or to serve on it, takes it
//! from [`hold_free_port`], which hands back the probe's listener still bound: a
//! bind after [`free_port`] has returned is the same race, with nothing to retry
//! it. `e2e_dev`'s `Dev::wait` retries through [`boot_on_ports`], and the racing-swap
//! boots of `e2e_prod_refusals` go through [`boot_on_free_port`] too. The bare [`free_port`] calls that remain
//! do not serve. A boot that only refuses exits before it binds, so it cannot
//! lose a port to `EADDRINUSE` (`e2e_config_removed`'s refusals and
//! `e2e_prod_refusals`' must-stay-closed ports). The dbproxy upstream ports in
//! `e2e_cancel_secret` are closed on purpose, so no child binds them.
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
use std::process::Output;
use std::sync::atomic::{AtomicU32, Ordering};

use rustix::fs::{FlockOperation, flock};
use rustix::io::Errno;

/// Directory creation with an explicit mode (see `mkdir.rs`).
#[path = "mkdir.rs"]
#[allow(clippy::duplicate_mod, dead_code)]
mod mkdir;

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

/// The per-user directory the reservation files live in, created `0700` if
/// missing. It is fixed rather than `std::env::temp_dir()`, because `TMPDIR`
/// differs between runs and every suite of this user must agree on one lock per
/// port. It must be a real directory owned by this user: a symlink or another
/// owner is an error, never a directory to lock files in.
fn reservation_dir() -> io::Result<PathBuf> {
    let uid = rustix::process::getuid().as_raw();
    let dir = PathBuf::from(format!("/tmp/blastit-e2e-ports-{uid}"));
    mkdir::create_private_dirs(&dir).map_err(|err| named(&dir, err))?;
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
/// exits. The probe listener is dropped before this returns, so a child that
/// binds the port races any process that takes no reservation: a boot must go
/// through [`boot_on_free_port`]. A test that binds the port itself takes it from
/// [`hold_free_port`] instead.
pub fn free_port() -> u16 {
    hold_free_port().0
}

/// [`free_port`] with the probe's own listener handed back, still bound, so the
/// caller holds the port from the first instant and no process can take it in
/// between. For a test that needs a busy port (a boot that must lose it) or a
/// port it serves on itself, where binding it again after [`free_port`] is the
/// race.
pub fn hold_free_port() -> (u16, TcpListener) {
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
        if let Ok(listener) = TcpListener::bind(("127.0.0.1", port)) {
            std::mem::forget(file);
            return (port, listener);
        }
    }
    panic!(
        "no free port in {FIRST_PORT}..={LAST_PORT}: each was bound, or locked by another test \
         process of this user (lock files in {}); stop other `cargo test` runs, or check \
         listeners with `ss -ltnp`",
        dir.display()
    );
}

/// Takes a port from [`hold_free_port`] and keeps it busy for the rest of the
/// process: a child's `bind` fails with `EADDRINUSE`, and a readiness probe gets
/// an end of file at once. A thread owns the listener and closes every connection
/// it accepts. Without that, the backlog takes the probe and never answers it,
/// and the probe waits out the request timeout of `views.rs` before it gives up.
#[allow(dead_code)] // only the boot-race legs hold a port busy
pub fn hold_busy() -> u16 {
    let (port, listener) = hold_free_port();
    std::thread::spawn(move || {
        while let Ok((stream, _)) = listener.accept() {
            drop(stream);
        }
    });
    port
}

/// How many ports a boot that another process beat to its port is given, the
/// first one included.
#[allow(dead_code)] // not every suite that includes this module retries a boot
pub const PORT_ATTEMPTS: u32 = 3;

/// Whether a boot's output says it lost its port to another process: the one
/// refusal a fresh port cures.
///
/// `EADDRINUSE` (errno 98) has a different text per C library: glibc's
/// `strerror` says "Address already in use", musl's says "Address in use" (the
/// CI's Alpine image prints `binding 127.0.0.1:28102: Address in use (os error
/// 98)`). Both spellings are the same errno, so both are matched; a predicate on
/// one spelling only retried on glibc hosts and failed on musl.
#[allow(dead_code)] // not every suite that includes this module matches boot output
pub fn lost_the_port(text: &str) -> bool {
    text.contains("Address already in use") || text.contains("Address in use")
}

/// [`lost_the_port`] for a finished boot's stdout and stderr.
#[allow(dead_code)] // not every suite that includes this module holds an `Output`
pub fn output_lost_the_port(output: &Output) -> bool {
    lost_the_port(&String::from_utf8_lossy(&output.stdout))
        || lost_the_port(&String::from_utf8_lossy(&output.stderr))
}

/// Runs `boot` on a port from `choose`, and again on the next one `choose` gives
/// while `lost` says the run lost that port to another process, at most
/// [`PORT_ATTEMPTS`] runs in all. `boot` receives the port to pass as `--port`,
/// and the last run's result is returned whether or not it was lost.
#[allow(dead_code)] // not every suite that includes this module retries a boot
pub fn boot_on_ports<T>(
    mut choose: impl FnMut() -> u16,
    mut boot: impl FnMut(u16) -> T,
    lost: impl Fn(&T) -> bool,
) -> T {
    let mut attempt = 1;
    loop {
        let port = choose();
        let result = boot(port);
        if attempt >= PORT_ATTEMPTS || !lost(&result) {
            return result;
        }
        eprintln!("port {port} was taken by another process; retrying on a fresh port");
        attempt += 1;
    }
}

/// [`boot_on_ports`] with [`free_port`] as the chooser.
#[allow(dead_code)] // not every suite that includes this module retries a boot
pub fn boot_on_free_port<T>(boot: impl FnMut(u16) -> T, lost: impl Fn(&T) -> bool) -> T {
    boot_on_ports(free_port, boot, lost)
}
