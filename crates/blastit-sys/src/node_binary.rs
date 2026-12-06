//! The write rule for the `node` binary (`ADR-0018` §4, R7): the one encoding that
//! the view pin, the stage-0 deployment gate and the host provenance fact all ask.
//!
//! Only root may write the binary. A `0755` file is admitted, and so is a `0775`
//! file whose group is root's (gid 0), because root's group is trusted: views clear
//! their supplementary groups, so no view is a member of it. Every other write is
//! refused: the other-write bit, a group write by any non-root group, and an access
//! ACL that can grant write. An ACL is refused on the group bits alone because the
//! group class of `st_mode` shows the ACL mask, so a named user's write reads as a
//! group write on a root-owned file.

use std::fs::File;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use rustix::fs::fgetxattr;
use rustix::io::Errno;

/// The attribute that holds a file's access ACL (`setfacl`, `getfacl`).
pub const ACCESS_ACL: &str = "system.posix_acl_access";

/// The refusal for an access ACL on a root-group `node`: the caller prefixes the file.
const ACL_REFUSAL: &str = "has an access ACL that can grant write; run setfacl -b";

/// The mode half of the rule: the reason (with the fix) a `node` with this `mode`
/// and `gid` is refused, or `None` when only root can write it.
///
/// `mode` may carry the file-type bits: only the permission bits count.
#[must_use]
pub fn binary_write_refusal(mode: u32, gid: u32) -> Option<String> {
    let mode = mode & 0o7777;
    if mode & 0o002 != 0 {
        Some(format!("is other-writable (mode {mode:o}); run chmod go-w"))
    } else if mode & 0o020 != 0 && gid != 0 {
        Some(format!(
            "is writable by group {gid} (mode {mode:o}); run chmod g-w"
        ))
    } else {
        None
    }
}

/// The whole rule for the binary at `path`: the mode and group rule, then the access
/// ACL when the group write that root's group admits could be an ACL's doing.
///
/// The file is opened and judged through that one descriptor, so the mode and the
/// ACL are read from the same inode.
///
/// # Errors
///
/// The `io::Error` of the open, the `fstat`, or an ACL read that is neither "no such
/// attribute" nor "no attributes on this filesystem": an unreadable file cannot be
/// judged, so it is refused by its caller, never admitted.
pub fn binary_refusal(path: &Path) -> io::Result<Option<String>> {
    let file = File::open(path)?;
    let meta = file.metadata()?;
    if let Some(reason) = binary_write_refusal(meta.mode(), meta.gid()) {
        return Ok(Some(reason));
    }
    if meta.mode() & 0o020 != 0 && meta.gid() == 0 && has_access_acl(&file)? {
        return Ok(Some(ACL_REFUSAL.to_owned()));
    }
    Ok(None)
}

/// Whether `file` carries an access ACL. A file with no ACL has no such attribute
/// (`ENODATA`), and a filesystem without extended attributes has no ACL (`ENOTSUP`);
/// any other error is returned, so the caller fails closed.
///
/// # Errors
///
/// The `io::Error` of `fgetxattr` for anything but "no attribute" or "unsupported".
pub fn has_access_acl(file: &File) -> io::Result<bool> {
    // A zero-length buffer asks the kernel for the value's size only.
    let mut probe = [0_u8; 0];
    match fgetxattr(file, ACCESS_ACL, &mut probe[..]) {
        Ok(_) => Ok(true),
        Err(errno) if errno == Errno::NODATA || errno == Errno::NOTSUP => Ok(false),
        Err(errno) => Err(io::Error::from(errno)),
    }
}
