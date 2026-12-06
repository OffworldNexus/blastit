//! "Does this file carry extended attribute `X`?" answered once (`ADR-0018` §4, D6).
//!
//! The `node` binary's access ACL and a file's capabilities both ask it. The errno
//! rule that makes the answer honest lives here and nowhere else: `ENODATA` (no such
//! attribute) and `ENOTSUP` (no extended attributes on this filesystem) are "absent",
//! and every other error is returned, so a caller that cannot make the check fails
//! closed instead of reading "absent" into it.
//!
//! There is one attribute query in this crate. The path form opens the path
//! `O_PATH` (search permission only, symlinks followed, the same walk a path query
//! makes) and asks about that descriptor through `/proc/self/fd/<n>`: an `O_PATH`
//! descriptor is not an open file that `fgetxattr` takes (`open(2)` lists what it
//! takes), so the magic link is the way to name it. The descriptor form asks through
//! the same `/proc/self/fd` name, so both forms read one inode.

use std::io;
use std::os::fd::{AsFd, AsRawFd};
use std::path::Path;

use rustix::fs::{Mode, OFlags, getxattr, open};
use rustix::io::Errno;

/// The size of the value of attribute `name` on the file at `path`, following
/// symlinks, or `None` when that file has no such attribute.
///
/// A zero-length value is `Some(0)`: the attribute is there, it is just empty. A
/// caller that needs a non-empty value (file capabilities) checks the length.
///
/// # Errors
///
/// The `io::Error` of opening `path` (a missing path is `NotFound`, never `None`),
/// or of the attribute query for anything but "no attribute" and "no attributes on
/// this filesystem".
pub fn value_len_path(path: &Path, name: &str) -> io::Result<Option<usize>> {
    let descriptor = open(path, OFlags::PATH | OFlags::CLOEXEC, Mode::empty())?;
    value_len_fd(&descriptor, name)
}

/// The size of the value of attribute `name` on the file `fd` refers to, or `None`
/// when that file has no such attribute. Used for the open file a caller already
/// holds, so the attribute and the caller's other checks read the same inode.
///
/// # Errors
///
/// The `io::Error` of the attribute query for anything but "no attribute" and "no
/// attributes on this filesystem", including a descriptor `/proc` cannot resolve.
pub fn value_len_fd(fd: impl AsFd, name: &str) -> io::Result<Option<usize>> {
    let through_proc = format!("/proc/self/fd/{}", fd.as_fd().as_raw_fd());
    // A zero-length buffer asks the kernel for the value's size only.
    let mut probe = [0_u8; 0];
    match getxattr(through_proc.as_str(), name, &mut probe[..]) {
        Ok(len) => Ok(Some(len)),
        Err(errno) => absent_or_error(errno),
    }
}

/// The one reading of an attribute errno: "no such attribute" and "no attributes on
/// this filesystem" are absence, anything else is the caller's error.
fn absent_or_error(errno: Errno) -> io::Result<Option<usize>> {
    if errno == Errno::NODATA || errno == Errno::NOTSUP {
        Ok(None)
    } else {
        Err(io::Error::from(errno))
    }
}
