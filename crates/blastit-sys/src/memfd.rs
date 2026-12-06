//! Sealed memory files: a text the supervisor hands to the image it execs,
//! fixed at the moment it is written (§4.6 step 6).
//!
//! A `memfd` is created close-on-exec, and the caller clears the flag for the
//! `execve` that carries it. It has no size bound of its own: the reader
//! chooses the limit it accepts, so a text that a pipe's capacity would refuse
//! is handed over whole.

use std::io::{self, Write};
use std::os::fd::{BorrowedFd, OwnedFd};

use rustix::fs::{MemfdFlags, SealFlags};

/// A sealed, close-on-exec memory file holding exactly `bytes`.
///
/// The bytes are written first, then the file is sealed against any further
/// write, growth or shrink, so what the descriptor holds is fixed for as long
/// as anything keeps it open. The file offset is left at the end: read it with
/// [`read_sealed`], which names its offsets.
///
/// # Errors
///
/// The `memfd_create`, write or seal failure, as the kernel reported it.
pub fn sealed_memfd(name: &str, bytes: &[u8]) -> io::Result<OwnedFd> {
    let fd = rustix::fs::memfd_create(name, MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING)
        .map_err(io::Error::from)?;
    let mut file = std::fs::File::from(fd);
    file.write_all(bytes)?;
    let fd = OwnedFd::from(file);
    rustix::fs::fcntl_add_seals(
        &fd,
        SealFlags::WRITE | SealFlags::GROW | SealFlags::SHRINK | SealFlags::SEAL,
    )
    .map_err(io::Error::from)?;
    Ok(fd)
}

/// The bytes of `fd` from offset 0, at most `limit + 1` of them.
///
/// Every read names its offset (`pread`), so the result does not depend on
/// where an earlier reader left the shared file offset, which an `execve`
/// carries across. The caller refuses a result longer than `limit`: reading one
/// byte past it is what tells an over-limit text from one that fits.
///
/// # Errors
///
/// The first failed read, as the kernel reported it.
pub fn read_sealed(fd: BorrowedFd<'_>, limit: usize) -> io::Result<Vec<u8>> {
    let ceiling = limit.saturating_add(1);
    let mut bytes = Vec::new();
    let mut chunk = vec![0_u8; 64 * 1024];
    while bytes.len() < ceiling {
        let want = chunk.len().min(ceiling - bytes.len());
        let read = rustix::io::pread(fd, &mut chunk[..want], bytes.len() as u64)
            .map_err(io::Error::from)?;
        if read == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..read]);
    }
    Ok(bytes)
}
