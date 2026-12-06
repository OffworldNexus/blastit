//! Open a shared object once and prove it is still the file that was inspected.
//!
//! `libphp`, `libpython` and the per-minor C shims are loaded **once**, through
//! `/proc/self/fd/<fd>`, and `(st_dev, st_ino)` is their whole record: the
//! descriptor keeps the inode allocated and nothing re-opens the file by path
//! afterwards (design `universal-distribution.md` §1.1).
//!
//! The entry a PHP view pins (`SCRIPT_FILENAME`, re-resolved by path per request)
//! is recorded in `pin::entry`: `EntryPin` with its `O_PATH` reference, shared by
//! every view that pins a path. The owner rule every pinned path answers to lives
//! here too ([`owner_refusal`], #383 A), so the Node view, the PHP view and the
//! Provenance judgement cannot disagree about who may own a pinned file.

mod entry;
mod record;

pub use self::entry::{EntryPin, EntryRefusal, record_entry};
pub use self::record::{Identity, Pin, VerifyError};

use std::fmt;
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};

use rustix::fs::{FileType, Mode, OFlags};
use rustix::io::Errno;

use crate::{read_sealed, sealed_memfd};

/// Why an object was not pinned. Every case is a refusal a boot prints.
#[derive(Debug)]
#[non_exhaustive]
pub enum PinError {
    /// The path is a symbolic link (`O_NOFOLLOW` -> `ELOOP`).
    Symlink { path: PathBuf },
    /// `open(2)` failed for any other reason.
    Open { path: PathBuf, detail: String },
    /// The object is not a regular file (a directory, a FIFO, a socket, …).
    NotRegular { path: PathBuf },
    /// The file is not the object that was inspected: `(st_dev, st_ino)` moved.
    IdentityChanged {
        path: PathBuf,
        expected_ino: u64,
        found_ino: u64,
    },
    /// `fstat(2)` on the freshly opened descriptor failed.
    Io { path: PathBuf, detail: String },
}

impl fmt::Display for PinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Symlink { path } => write!(
                f,
                "{}: is a symbolic link, and a shared object this build loads is never a link; \
                 restore it and restart blastit",
                path.display()
            ),
            Self::Open { path, detail } => write!(
                f,
                "{}: cannot be opened read-only (O_NOFOLLOW): {detail}",
                path.display()
            ),
            Self::NotRegular { path } => write!(f, "{} is not a regular file", path.display()),
            Self::IdentityChanged {
                path,
                expected_ino,
                found_ino,
            } => write!(
                f,
                "{} was replaced after blastit inspected it (inode {expected_ino} is now \
                 {found_ino}); restore the file and restart blastit",
                path.display()
            ),
            Self::Io { path, detail } => {
                write!(f, "{}: it cannot be inspected ({detail})", path.display())
            }
        }
    }
}

impl std::error::Error for PinError {}

/// Opens `path` as a shared object and refuses a file whose identity moved.
///
/// `O_RDONLY | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK`, and it must be a regular
/// file. `O_NONBLOCK` matters: a FIFO left at a library's path makes a plain
/// read-only `open(2)` wait for a writer, and a boot must refuse that path
/// rather than hang before its listener binds.
///
/// # Errors
///
/// [`PinError`] for a symlink, an open failure, a non-file, a moved identity,
/// or a failed `fstat(2)`.
pub fn open_pinned(path: &Path, expected: Option<(u64, u64)>) -> Result<OwnedFd, PinError> {
    let descriptor = rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
    )
    .map_err(|err| match err {
        Errno::LOOP => PinError::Symlink {
            path: path.to_path_buf(),
        },
        other => PinError::Open {
            path: path.to_path_buf(),
            detail: other.to_string(),
        },
    })?;
    let stat = rustix::fs::fstat(&descriptor).map_err(|err| PinError::Io {
        path: path.to_path_buf(),
        detail: err.to_string(),
    })?;
    if !FileType::from_raw_mode(stat.st_mode).is_file() {
        return Err(PinError::NotRegular {
            path: path.to_path_buf(),
        });
    }
    if let Some((dev, ino)) = expected
        && (stat.st_dev != dev || stat.st_ino != ino)
    {
        return Err(PinError::IdentityChanged {
            path: path.to_path_buf(),
            expected_ino: ino,
            found_ino: stat.st_ino,
        });
    }
    Ok(descriptor)
}

/// Opens `path` read-only, following a symbolic link, for an object whose identity a
/// [`Pin`] recorded: the descriptor is then judged with [`verify_held`]. `O_NONBLOCK`,
/// so a FIFO put at the path cannot hang the open; the descriptor is close-on-exec.
///
/// # Errors
///
/// [`io::Error`] when the path cannot be opened.
pub fn open_followed(path: &Path) -> io::Result<OwnedFd> {
    rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    )
    .map_err(io::Error::from)
}

/// Copies the object `pin` recorded into a new sealed memory file named `name`, from
/// the descriptor the copy holds and never from the path again. The path is opened once
/// ([`open_followed`]), the descriptor is judged against the record ([`verify_held`]),
/// its bytes are read through it ([`read_sealed`]), and it is judged again, so a write
/// that lands during the read is refused rather than copied. The copy is sealed
/// ([`sealed_memfd`]): no later write, growth or shrink reaches it.
///
/// # Errors
///
/// [`VerifyError::Changed`] when the object is no longer the one recorded, and
/// [`VerifyError::Io`] for any failed system call.
pub fn seal_held(pin: &Pin, name: &str) -> Result<OwnedFd, VerifyError> {
    let fd = open_followed(pin.path()).map_err(VerifyError::Io)?;
    verify_held(pin, fd.as_fd())?;
    let size = usize::try_from(pin.file().size).map_err(|_| {
        VerifyError::Io(io::Error::new(
            io::ErrorKind::InvalidData,
            "its length does not fit in memory",
        ))
    })?;
    let bytes = read_sealed(fd.as_fd(), size).map_err(VerifyError::Io)?;
    verify_held(pin, fd.as_fd())?;
    if bytes.len() != size {
        return Err(VerifyError::Changed("its length changed"));
    }
    sealed_memfd(name, &bytes).map_err(VerifyError::Io)
}

/// Compares the object `fd` holds with the identity `pin` recorded, read from the
/// descriptor itself (`fstat`) and compared field by field ([`Identity::changed`]).
/// A descriptor keeps the inode it was opened on: a swap of the path it came from is
/// no change here, while a rewrite of that inode, or a new length, change time, mode
/// or owner, is. This is the check a loader's descriptor is held to before the load.
///
/// # Errors
///
/// [`VerifyError::Changed`] with the first field that differs, or
/// [`VerifyError::Io`] when `fstat(2)` fails.
pub fn verify_held(pin: &Pin, fd: BorrowedFd<'_>) -> Result<(), VerifyError> {
    let stat = rustix::fs::fstat(fd).map_err(|err| VerifyError::Io(err.into()))?;
    let now = Identity::of_stat(&stat).map_err(VerifyError::Io)?;
    match pin.file().changed(&now) {
        None => Ok(()),
        Some(reason) => Err(VerifyError::Changed(reason)),
    }
}

/// A pinned shared object: the descriptor, its `/proc/self/fd/<fd>` spelling,
/// and the path it was opened from.
#[derive(Debug)]
pub struct SharedObject {
    fd: OwnedFd,
    source: PathBuf,
}

impl SharedObject {
    /// [`open_pinned`]'s descriptor, kept as the object it names.
    pub fn open(path: &Path, expected: Option<(u64, u64)>) -> Result<Self, PinError> {
        Ok(Self {
            fd: open_pinned(path, expected)?,
            source: path.to_path_buf(),
        })
    }

    /// `/proc/self/fd/<fd>`, the only name a load uses.
    ///
    /// Both languages' loaders `dlopen` **this**, so the directory around the
    /// original path cannot be swapped between verification and the load.
    #[must_use]
    pub fn path(&self) -> PathBuf {
        PathBuf::from(format!("/proc/self/fd/{}", self.fd.as_raw_fd()))
    }

    /// The path this object was opened from — what a refusal names, never the
    /// `/proc/self/fd/<fd>` spelling.
    #[must_use]
    pub fn source(&self) -> &Path {
        &self.source
    }

    /// The live `(st_dev, st_ino)`, re-read from the descriptor itself.
    pub fn identity(&self) -> io::Result<(u64, u64)> {
        let stat = rustix::fs::fstat(&self.fd).map_err(io::Error::from)?;
        Ok((stat.st_dev, stat.st_ino))
    }

    /// The owner uid of the pinned object, read from the descriptor itself, for the
    /// owner rule ([`owner_refusal`]).
    ///
    /// # Errors
    ///
    /// [`io::Error`] when `fstat(2)` on the descriptor fails.
    pub fn owner(&self) -> io::Result<u32> {
        let stat = rustix::fs::fstat(&self.fd).map_err(io::Error::from)?;
        Ok(stat.st_uid)
    }

    /// The raw descriptor, for a caller that keeps it across an `execve`.
    #[must_use]
    pub fn as_raw_fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }
}

/// What a pinned path names, for the owner rule and its refusal (#478).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinnedKind {
    /// A regular file.
    File,
    /// A folder (a tree the boot reads).
    Folder,
    /// A symbolic link, judged by its own owner.
    Link,
}

impl PinnedKind {
    /// The noun a refusal names the path by.
    #[must_use]
    pub fn noun(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Folder => "folder",
            Self::Link => "symbolic link",
        }
    }

    /// The command that fixes the owner. A link has no owner of its own to change
    /// any other way, so it takes `chown -h`.
    #[must_use]
    fn chown(self) -> &'static str {
        match self {
            Self::File | Self::Folder => "chown root",
            Self::Link => "chown -h root",
        }
    }
}

/// The owner rule every pinned path answers to (`ADR-0010` §3, `B2`, #478, #383 A):
/// a file, a symbolic link or a folder on the way to a pinned path is owned by root
/// or by init's own uid, and by nobody else. It is the same for every route uid: a
/// file owned by any route's uid is refused for every slot, not only the slot it
/// belongs to. Shared by every pinned-path check, so the rule and its wording are
/// written once.
///
/// `init_uid` is this boot's effective uid, passed in by the caller. This function
/// reads no environment and no process identity, so it is a pure judgement of
/// `(owner, init_uid)`.
///
/// Returns the clause that names the owner and the fix (ending in a period), or
/// `None` when the owner is admitted. The clause names the path once, in its `Fix:`
/// command; a caller that prints the path in front gets it twice, once to identify
/// the file and once to paste into the fix. [`owner_refusal`] is the same sentence
/// with the path in front.
#[must_use]
pub fn owner_clause(path: &Path, kind: PinnedKind, owner: u32, init_uid: u32) -> Option<String> {
    if owner == 0 || owner == init_uid {
        return None;
    }
    Some(format!(
        "is a {} owned by uid {owner}; only root or init's uid ({init_uid}) may own it. Fix: \
         {} {}.",
        kind.noun(),
        kind.chown(),
        path.display()
    ))
}

/// [`owner_clause`] as one sentence: the path, then the clause (ending in a period),
/// or `None` when the owner is admitted.
#[must_use]
pub fn owner_refusal(path: &Path, kind: PinnedKind, owner: u32, init_uid: u32) -> Option<String> {
    owner_clause(path, kind, owner, init_uid).map(|clause| format!("{} {clause}", path.display()))
}
