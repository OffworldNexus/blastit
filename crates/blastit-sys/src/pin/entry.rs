//! The entry a PHP view pins `entrypoint php` with, and the owner rule that admits
//! it (`ADR-0010` §3, R7; #383 A).
//!
//! `SCRIPT_FILENAME` is re-resolved by path on every request, so an entry cannot be
//! pinned by a descriptor the way `libphp` and the shim are. Its record is the shared
//! [`Identity`] of the inode at the end of the path, held beside an `O_PATH`
//! reference that keeps the inode from being handed back to a later `create`.
//! [`record_entry`] takes that record, refuses an owner the rule does not admit, and
//! judges a link the entry names by the link's own owner, as the Node view does.

use std::os::fd::OwnedFd;
use std::path::Path;

use rustix::fs::{FileType, Mode, OFlags};

use super::record::Identity;
use super::{PinnedKind, owner_refusal};

/// The record of a pinned `entrypoint php`: the shared [`Identity`] of the inode it
/// named at boot. Its `st_size` and `st_ctime` say whether it was rewritten in place
/// (`cp`, `tar -x`, a deploy keep the inode); `st_ctime` is kernel-stamped and no
/// user can set it back, so only a write inside the same coarse-clock tick (~1–4 ms)
/// is the documented residual (`docs/security.md` "PHP front controllers").
pub type EntryPin = Identity;

/// Why an entry could not be pinned.
#[derive(Debug)]
pub enum EntryRefusal {
    /// The path cannot be opened or inspected; the detail is the system's.
    Unreadable(String),
    /// The path names something other than a regular file.
    NotRegular,
    /// The owner rule refuses the file or the link it names. The sentence names the
    /// path, the owner and the fix, and is the whole refusal.
    Owner(String),
}

/// Records the entry at `path` and holds an `O_PATH` reference on it.
///
/// The path is followed, as `libphp` follows `SCRIPT_FILENAME`, so the record is the
/// inode at the end of the path. The owner rule is applied twice: to the symbolic
/// link at `path`, when it is one (`PinnedKind::Link`), and to the file it names
/// (`PinnedKind::File`). A link on the way to `path` is the caller's own concern, as
/// the folder rule is elsewhere.
///
/// `init_uid` is this boot's effective uid, passed in by the caller. This function
/// reads no environment and no process identity.
///
/// # Errors
///
/// [`EntryRefusal::Unreadable`] when the path cannot be opened or inspected,
/// [`EntryRefusal::NotRegular`] when it names anything but a regular file, and
/// [`EntryRefusal::Owner`] when the owner rule refuses the link or the file.
pub fn record_entry(path: &Path, init_uid: u32) -> Result<(EntryPin, OwnedFd), EntryRefusal> {
    let fd = rustix::fs::open(path, OFlags::PATH | OFlags::CLOEXEC, Mode::empty())
        .map_err(|err| EntryRefusal::Unreadable(err.to_string()))?;
    let link = rustix::fs::lstat(path).map_err(|err| EntryRefusal::Unreadable(err.to_string()))?;
    if FileType::from_raw_mode(link.st_mode).is_symlink()
        && let Some(sentence) = owner_refusal(path, PinnedKind::Link, link.st_uid, init_uid)
    {
        return Err(EntryRefusal::Owner(sentence));
    }
    // One resolution: the record is `fstat` of the descriptor that is kept, so the
    // numbers and the reference cannot disagree.
    let stat = rustix::fs::fstat(&fd).map_err(|err| EntryRefusal::Unreadable(err.to_string()))?;
    if !FileType::from_raw_mode(stat.st_mode).is_file() {
        return Err(EntryRefusal::NotRegular);
    }
    if let Some(sentence) = owner_refusal(path, PinnedKind::File, stat.st_uid, init_uid) {
        return Err(EntryRefusal::Owner(sentence));
    }
    let pin = Identity::of_stat(&stat).map_err(|err| EntryRefusal::Unreadable(err.to_string()))?;
    Ok((pin, fd))
}
