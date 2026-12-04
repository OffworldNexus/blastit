//! The wire of the visibility probe: the notes and the one answer that the
//! child writes to a pipe, and how the parent reads them against its deadline.

use std::ffi::CString;
use std::io;
use std::os::fd::{BorrowedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::child::{read_one, wait_readable};

use super::ask::{Probe, Spoken, TimedOut, Verdict};
use super::policy::{first_blocking_ancestor, sticky_protects};
use super::types::{DroppedTo, Target};

/// The first byte of an answer.
const ANSWER_FINE: u8 = 0;
const ANSWER_NOTHING: u8 = 1;
const ANSWER_FOUND: u8 = 2;

/// The first byte of a "this is the target I am starting on" note.
const ANSWER_WORKING: u8 = 0xff;

/// The bytes of one answer: kind, index, depth, mode, uid, gid, errno.
const ANSWER_BYTES: usize = 1 + 4 * 6;

/// Writes the child's answer, noting each target before it is asked about.
///
/// The notes are what makes a timeout nameable: they are written *before* the
/// `access(2)` that may never return, so the parent always knows which path the
/// child was on.
pub(super) fn write_answer(
    fd: RawFd,
    uid: u32,
    targets: &[Target],
    ask: Probe,
    dropped: &DroppedTo,
) {
    if let Err(error) = blastit_sys::drop_privileges(uid) {
        // The kernel cannot be asked from here at all: the caller falls back to
        // the mode bits.
        let errno = error.raw_os_error().unwrap_or(libc::EPERM);
        write_bytes(fd, &answer(ANSWER_NOTHING, 0, 0, 0, 0, 0, errno));
        return;
    }
    for (index, target) in targets.iter().enumerate() {
        write_bytes(fd, &working(index));
        let Some(name) = cstring(&target.path) else {
            continue;
        };
        // SAFETY: `access` takes a NUL-terminated path and a bitmask of R_OK,
        // W_OK, X_OK and F_OK; it reads no memory of ours.
        let granted = unsafe { libc::access(name.as_ptr(), ask.bits()) } == 0;
        if granted != ask.wants_grant() {
            // Not the answer this question is looking for: reachable, when the
            // question was "can this uid reach it", or unreachable, when it was
            // "may this uid write it".
            continue;
        }
        let errno = if ask.wants_grant() {
            // Success has no errno, and the write refusal does not report one.
            0
        } else {
            io::Error::last_os_error()
                .raw_os_error()
                .unwrap_or(libc::EACCES)
        };
        // For the read and execute questions the target itself failed. Name the
        // first directory above it that does not let `uid` through — from the
        // outermost down, because that is the one an operator has to open first
        // — and the target itself when every ancestor is passable (the file is
        // simply not readable or not executable).
        let (depth, blocked) = if ask.wants_grant() {
            (0usize, target.path.clone())
        } else {
            let depth = first_blocking_ancestor(&target.path);
            let blocked = if depth == 0 {
                target.path.clone()
            } else {
                target
                    .path
                    .ancestors()
                    .nth(depth)
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| target.path.clone())
            };
            (depth, blocked)
        };
        // What the refusal is about, as the kernel and the filesystem see it. A
        // directory that is already open to `uid` through its own group is not a
        // blocker, so this is only read for the path the answer names.
        let Ok(metadata) = std::fs::metadata(&blocked) else {
            // Gone between the `access` and the `stat`: nothing to name.
            continue;
        };
        let mode = metadata.permissions().mode();
        // A sticky directory a uid may write is not a way into the entry below
        // it: the sticky bit stops that uid unlinking or renaming an entry it
        // does not own. It *is* one when the child is the uid's own, or when
        // there is nothing there yet — a file with a fresh name is what a sticky
        // directory does allow.
        if ask.reads_sticky()
            && mode & 0o1000 != 0
            && sticky_protects(metadata.uid(), &target.child, uid, dropped)
        {
            continue;
        }
        write_bytes(
            fd,
            &answer(
                ANSWER_FOUND,
                index,
                depth,
                mode & 0o7777,
                metadata.uid(),
                metadata.gid(),
                errno,
            ),
        );
        return;
    }
    write_bytes(fd, &answer(ANSWER_FINE, 0, 0, 0, 0, 0, 0));
}

/// One answer: what happened, which target, how far above it, and the facts.
fn answer(
    kind: u8,
    index: usize,
    depth: usize,
    mode: u32,
    uid: u32,
    gid: u32,
    errno: i32,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(ANSWER_BYTES);
    out.push(kind);
    for field in [index as u32, depth as u32, mode, uid, gid, errno as u32] {
        out.extend_from_slice(&field.to_le_bytes());
    }
    out
}

/// The note that says which target the child is starting on.
fn working(index: usize) -> [u8; 5] {
    let mut out = [ANSWER_WORKING, 0, 0, 0, 0];
    out[1..5].copy_from_slice(&(index as u32).to_le_bytes());
    out
}

pub(super) fn cstring(path: &Path) -> Option<CString> {
    CString::new(path.as_os_str().as_bytes()).ok()
}

/// Writes bytes to the pipe, ignoring a short write: the child says what it can
/// and `_exit`s, and the parent's deadline bounds the rest.
fn write_bytes(fd: RawFd, bytes: &[u8]) {
    // SAFETY: `write` takes a descriptor, a buffer and its length.
    unsafe { libc::write(fd, bytes.as_ptr().cast(), bytes.len()) };
}

/// Reads the child's answer, within `deadline`.
///
/// The stream is the notes and then one answer, so a child that never answers
/// still says which target it was on.
///
/// # Errors
///
/// [`TimedOut`], naming the target the child was on, when the deadline passed
/// before the answer did. Nothing here waits past it.
pub(super) fn read_answer(
    fd: RawFd,
    targets: &[Target],
    deadline: Instant,
) -> Result<Spoken, TimedOut> {
    // SAFETY: the descriptor is the read end of a pipe this process made and
    // still owns.
    let borrowed = unsafe { BorrowedFd::borrow_raw(fd) };
    let mut working_on = None;
    let mut header = [0u8; 1];
    loop {
        match read_exactly(borrowed, &mut header, deadline) {
            Ok(Read::Filled) => {}
            Ok(Read::Timeout) => {
                return Err(TimedOut {
                    path: name_of(targets, working_on),
                });
            }
            // The child is gone without answering — it could not drop, or a
            // signal took it: the mode bits are the only answer there is.
            Ok(Read::End) | Err(_) => return Ok(Spoken::NoProbe),
        }
        let kind = header[0];
        let rest = if kind == ANSWER_WORKING {
            4
        } else {
            ANSWER_BYTES - 1
        };
        let mut bytes = vec![0u8; rest];
        match read_exactly(borrowed, &mut bytes, deadline) {
            Ok(Read::Filled) => {}
            Ok(Read::Timeout) => {
                return Err(TimedOut {
                    path: name_of(targets, working_on),
                });
            }
            Ok(Read::End) | Err(_) => return Ok(Spoken::NoProbe),
        }
        if kind == ANSWER_WORKING {
            working_on =
                Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize);
            continue;
        }
        let field = |at: usize| -> u32 {
            let mut four = [0u8; 4];
            four.copy_from_slice(&bytes[at * 4..at * 4 + 4]);
            u32::from_le_bytes(four)
        };
        let verdict = Verdict {
            index: field(0) as usize,
            depth: field(1) as usize,
            mode: field(2),
            uid: field(3),
            gid: field(4),
            errno: field(5) as i32,
        };
        return match kind {
            ANSWER_FINE => Ok(Spoken::Fine),
            ANSWER_FOUND => Ok(Spoken::Found(verdict)),
            _ => Ok(Spoken::NoProbe),
        };
    }
}

/// The path a timeout is reported against: the target the child was on, or the
/// first one when it never said.
fn name_of(targets: &[Target], working_on: Option<usize>) -> PathBuf {
    let index = working_on.unwrap_or(0);
    targets
        .get(index)
        .or_else(|| targets.first())
        .map(|target| target.path.clone())
        .unwrap_or_default()
}

/// How one `read_exactly` ended.
enum Read {
    /// The bytes asked for arrived.
    Filled,
    /// The deadline passed first.
    Timeout,
    /// The other end is closed.
    End,
}

/// Reads exactly `bytes` before `deadline`; the budget shrinks as it goes, so a
/// child that trickles cannot hold the boot past it.
fn read_exactly(fd: BorrowedFd<'_>, bytes: &mut [u8], deadline: Instant) -> io::Result<Read> {
    for slot in bytes.iter_mut() {
        let budget = deadline.saturating_duration_since(Instant::now());
        if !wait_readable(fd, budget)? {
            return Ok(Read::Timeout);
        }
        match read_one(fd)? {
            Some(byte) => *slot = byte,
            None => return Ok(Read::End),
        }
    }
    Ok(Read::Filled)
}
