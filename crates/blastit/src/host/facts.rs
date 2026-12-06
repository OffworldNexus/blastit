//! The facts about a path that the placement decision and the provenance
//! checks read: whether a file carries file capabilities, whether two paths
//! are one file, and whether another uid could replace a path (D6).

use std::ffi::CString;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use super::EXEC;

/// Whether `path` carries file capabilities (`security.capability`, D6).
///
/// This is the attribute the kernel reads at an `execve` to grant the file's
/// permitted set; a child whose bounding set is empty cannot honour it, which is
/// why the boot refuses to point a child at such a file at all (B1, B2). The
/// path is followed (a symlink is as capable as its target, because the kernel
/// reads the resolved inode's attribute).
///
/// # Errors
///
/// Only the errnos that are *not* an answer. `ENODATA` is the ordinary "no
/// attribute"; `ENOTSUP` means this filesystem has no extended attributes at
/// all (`/proc`, a bare tmpfs), so nothing on it can carry file capabilities and
/// that is an answer too. Anything else — `EACCES` on a file we may not read,
/// `ENOENT` on one that is not there — is returned: a capability check that
/// cannot be made must not be read as "no capabilities".
pub fn has_file_caps(path: &Path) -> io::Result<bool> {
    let path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::other("a path cannot contain a NUL byte"))?;
    // SAFETY: `getxattr` takes a NUL-terminated path, a NUL-terminated name, a
    // buffer and its length; a null buffer of length zero asks for the size, and
    // it reads no memory we do not own.
    let size = unsafe {
        libc::getxattr(
            path.as_ptr(),
            c"security.capability".as_ptr(),
            std::ptr::null_mut(),
            0,
        )
    };
    if size >= 0 {
        return Ok(size > 0);
    }
    let err = io::Error::last_os_error();
    match caps_from_errno(err.raw_os_error()) {
        Some(caps) => Ok(caps),
        None => Err(io::Error::new(
            err.kind(),
            format!("{}: {err}", path.to_string_lossy()),
        )),
    }
}

/// What an `errno` from `getxattr` means for a capability check (D6).
///
/// `Some(false)` for the two that are an *answer* — `ENODATA` ("there is no
/// such attribute") and `ENOTSUP` ("this filesystem has no extended attributes
/// at all", so nothing on it can carry file capabilities) — and `None` for
/// everything else, which the caller surfaces as an error: an `EACCES` on a file
/// this process may not read, or an `ENOENT` on one that is not there, must not
/// be mistaken for "no capabilities".
pub fn caps_from_errno(errno: Option<i32>) -> Option<bool> {
    match errno {
        Some(libc::ENODATA) | Some(libc::ENOTSUP) => Some(false),
        _ => None,
    }
}

/// Whether two paths are the same file, symlinks followed (D6/B1).
///
/// The device and inode numbers, not the names: `python`, `python3`,
/// `python3.13` and a copy called `python3.13-init` can be the same file, a
/// symlink chain, or different files, and what the kernel grants at an `execve`
/// depends on the inode.
pub fn same_file(left: &Path, right: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (std::fs::metadata(left), std::fs::metadata(right)) {
        (Ok(left), Ok(right)) => left.dev() == right.dev() && left.ino() == right.ino(),
        _ => false,
    }
}

/// The facts about a path that decide whether another uid could replace it
/// (D6/B2): its own permissions and its parent's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Facts {
    /// The uid that owns the file.
    pub owner: u32,
    /// Whether the file is group- or other-writable.
    pub writable_by_others: bool,
    /// Whether a uid other than root could write it through a bit root's group
    /// does not grant: the other-write bit, or a group-write bit on a group other
    /// than root's (gid 0). A claim that admits a root-group write (the `node`
    /// binary, `ADR-0018` §4) is judged by this instead of [`Self::writable_by_others`].
    pub writable_beyond_root_group: bool,
    /// Whether any directory above it is group- or other-writable.
    pub directory_writable_by_others: bool,
}

/// Reads [`Facts`] for `path`, following symlinks.
///
/// # Errors
///
/// [`std::io::Error`] when the file or one of its directories cannot be
/// inspected, which is a path that cannot be checked and therefore cannot be
/// used.
pub fn facts_of(path: &Path) -> io::Result<Facts> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let metadata = std::fs::metadata(path)?;
    let mode = metadata.permissions().mode();
    // `S_IWGRP | S_IWOTH`: anybody but the owner may write it, so anybody but
    // the owner may replace the binary the children `execve`.
    let writable_by_others = mode & (0o020 | 0o002) != 0;
    // The `node` binary's mode rule, asked rather than restated (`ADR-0018` §4).
    let writable_beyond_root_group =
        blastit_sys::node_binary::binary_write_refusal(mode, metadata.gid()).is_some();
    let mut directory_writable_by_others = false;
    let mut directory = path.parent();
    while let Some(current) = directory {
        if traditional_exists(current) {
            let parent = std::fs::metadata(current)?;
            directory_writable_by_others |= parent.permissions().mode() & (0o020 | 0o002) != 0;
        }
        directory = current.parent();
    }
    Ok(Facts {
        owner: metadata.uid(),
        writable_by_others,
        writable_beyond_root_group,
        directory_writable_by_others,
    })
}

/// Whether a path exists, without following a final symlink (D6).
fn traditional_exists(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// Refuses a capability-free program another uid could replace (D6/B2).
///
/// `BLASTIT_EXEC` names the binary a *child* `execve`s for `--role=dbproxy`. If
/// that file — or any directory above it — can be written by a uid other than
/// root and init's own, then that uid decides what runs next: it could put a
/// program of its own there, and dbproxy holds the real credentials (§2.2).
/// `/tmp` is the obvious trap (mode `1777`), and the message says so.
///
/// # Errors
///
/// A sentence naming the file, what is wrong with it, and where such a binary
/// belongs. The facts come from [`facts_of`], so an unreadable path is an error
/// rather than an assumption.
pub fn plain_is_protected(path: &Path, init_uid: u32) -> Result<(), String> {
    let facts = facts_of(path).map_err(|err| {
        format!(
            "{EXEC}={}: cannot be inspected ({err}), so the boot cannot tell whether another \
             uid could replace it",
            path.display()
        )
    })?;
    protected(&facts, init_uid).map_err(|wrong| {
        format!(
            "{EXEC}={} could be replaced by another uid: {wrong}. Point it at a binary in a \
             directory only root or init's uid can write, owned by root or by init's uid and \
             not writable by anyone else",
            path.display()
        )
    })
}

/// Whether [`Facts`] describe a file no other uid can replace (D6/B2).
///
/// Pure, so every combination of owner and mode is a unit test.
///
/// # Errors
///
/// What is wrong with it, in the words of the message [`plain_is_protected`]
/// builds.
pub fn protected(facts: &Facts, init_uid: u32) -> Result<(), String> {
    let mut wrong = Vec::new();
    if facts.owner != 0 && facts.owner != init_uid {
        wrong.push(format!(
            "it is owned by uid {}, and only root or init's uid ({init_uid}) may own it",
            facts.owner
        ));
    }
    if facts.writable_by_others {
        wrong.push("it is group- or other-writable".to_string());
    }
    if facts.directory_writable_by_others {
        wrong.push(
            "a directory above it is group- or other-writable (a temporary directory, or \
             `/tmp`, is the usual one)"
                .to_string(),
        );
    }
    if wrong.is_empty() {
        return Ok(());
    }
    Err(wrong.join("; "))
}
