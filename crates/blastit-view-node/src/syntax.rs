//! The line of a syntax error in a `blastit dev` boot (`#645`).
//!
//! A module's `SyntaxError` from `import()` carries its class and message on Node 22,
//! 24 and 26, but no position. So the boot runs Node's own parser once, on the entry,
//! with the pinned `node` and the view's flags: `node --check <entry>`. `--check` only
//! parses, so no application code runs.
//!
//! The check is a fresh child forked through the composition root's forker, and it
//! keeps **only** its stdio and the pinned `node` descriptor. Every other descriptor is
//! closed before the exec, because a descriptor without `FD_CLOEXEC` would otherwise
//! reach the parser: the supervisor's listeners and proxy sockets. The child leads its
//! own process group, so [`end_probe`] can end it as a whole, and it is bounded by the
//! boot probe's clock limit, the one number a boot has for this (`BLASTIT_PROBE_TIMEOUT_MS`).
//! A check that does not finish in that time is killed and reaped and yields no line.

use std::ffi::CString;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::time::Duration;

use blastit_sys::child::child_exit;
use blastit_sys::{Fork, close_fds_except, dup_onto, end_probe, exec_fd, set_cloexec};
use blastit_view::spawn::{ForkProtocol, Forker};
use rustix::fs::{MemfdFlags, memfd_create};

/// The most of the check's stderr that is read: a syntax error's header is its first line.
const STDERR_KEEP: u64 = 8 * 1024;

/// The `<file>:<line>` of `entry` as `node --check` reports it, project-relative
/// (`handler.mjs:2`), or `None` when the check does not start, does not finish within
/// `within`, or prints no header for the entry.
pub fn entry_line(
    forker: Forker<'_>,
    protocol: ForkProtocol,
    node: BorrowedFd<'_>,
    entry: &Path,
    project: &Path,
    within: Duration,
) -> Option<String> {
    let argv = argv(entry)?;
    // The check's stderr is a memfd: the child writes it, and the parent reads it back once
    // the check has ended, so nothing needs draining while the child runs.
    let stderr = memfd_create("blastit-syntax-check", MemfdFlags::CLOEXEC).ok()?;
    let devnull = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/null")
        .ok()?;
    let pid = match forker(protocol).ok()? {
        Fork::Parent(pid) => pid,
        Fork::Child => check_child(node, &argv, project, &devnull, &stderr),
    };
    // Waits up to `within` for the check to finish, then kills its group and its pid and reaps it.
    let _ = end_probe(pid, within);
    let mut file = File::from(stderr);
    file.seek(SeekFrom::Start(0)).ok()?;
    let mut text = Vec::new();
    file.take(STDERR_KEEP).read_to_end(&mut text).ok()?;
    header(&String::from_utf8_lossy(&text), entry, project)
}

/// `node --experimental-detect-module --check <entry>`, the arguments the view's own
/// bootstrap run uses for module detection, so a `.js` entry is parsed as the view parses it.
fn argv(entry: &Path) -> Option<Vec<CString>> {
    Some(vec![
        c"node".to_owned(),
        c"--experimental-detect-module".to_owned(),
        c"--check".to_owned(),
        CString::new(entry.as_os_str().as_bytes()).ok()?,
    ])
}

/// Everything the check child does after the fork. Never returns.
///
/// Its own process group first (so [`end_probe`] names only the check), its working
/// directory is the project, its stdio is `/dev/null`, `/dev/null` and the stderr memfd, and
/// then every other descriptor is closed: the pinned `node` is kept, close-on-exec, so it
/// goes at the exec. The environment is empty.
fn check_child(
    node: BorrowedFd<'_>,
    argv: &[CString],
    project: &Path,
    devnull: &File,
    stderr: &OwnedFd,
) -> ! {
    if let Err(err) = rustix::process::setpgid(None, None) {
        child_exit(&format!("syntax check: setpgid: {err}"), 1);
    }
    if let Err(err) = rustix::process::chdir(project) {
        child_exit(&format!("syntax check: chdir: {err}"), 1);
    }
    for (fd, target) in [
        (devnull.as_fd(), 0),
        (devnull.as_fd(), 1),
        (stderr.as_fd(), 2),
    ] {
        if let Err(err) = dup_onto(fd, target) {
            child_exit(&format!("syntax check: stdio: {err}"), 1);
        }
    }
    if let Err(err) = close_fds_except(&[0, 1, 2, node.as_raw_fd()]) {
        child_exit(&format!("syntax check: close descriptors: {err}"), 1);
    }
    if let Err(err) = set_cloexec(node, true) {
        child_exit(&format!("syntax check: node: {err}"), 1);
    }
    let err = exec_fd(node, argv, &[]);
    child_exit(&format!("syntax check: exec node: {err}"), 1)
}

/// The first line of `text` that is `<path>:<digits>` for `entry` (`file:///…` or a
/// path), with the path made project-relative. A syntax error's own stack carries no such
/// line, and no other line of the check's output is taken for one.
fn header(text: &str, entry: &Path, project: &Path) -> Option<String> {
    let name = entry.file_name()?;
    text.lines().find_map(|line| {
        let (path, number) = line.trim_end().rsplit_once(':')?;
        if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let path = Path::new(path.strip_prefix("file://").unwrap_or(path));
        if !path.is_absolute() || path.file_name() != Some(name) {
            return None;
        }
        let shown = path.strip_prefix(project).unwrap_or(Path::new(name));
        Some(format!("{}:{number}", shown.display()))
    })
}
