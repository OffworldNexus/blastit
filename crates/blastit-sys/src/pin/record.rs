//! The record a pinned path is judged against: what the path named when blastit took
//! it, and the one comparison every view runs against it later (`ADR-0018` point 4,
//! `ADR-0010` §3).
//!
//! [`Identity`] is the record of one object. `(st_dev, st_ino)` says *which* file;
//! `st_size` and `st_ctime` say whether it was rewritten in place (`cp`, `tar -x`, a
//! deploy keep the inode), since the kernel stamps `st_ctime` on every write and
//! metadata change and no user can set it back; `st_mode` and `st_uid` say whether
//! its permissions or owner moved.
//!
//! [`Pin`] is the record of a path: the object it names, and the symbolic link at
//! the path when it was one. A link names whatever its owner chose, so it is judged
//! on its own identity before the object it names. Views keep what is theirs on
//! top of this (a Node view's modes and reasons, a PHP view's `O_PATH` reference).

use std::fs::Metadata;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use rustix::fs::{FileType, Stat};

/// The identity of one object at one moment: the fields a pin compares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    /// `st_dev`.
    pub dev: u64,
    /// `st_ino`.
    pub ino: u64,
    /// `st_size`.
    pub size: u64,
    /// `st_ctime`, whole seconds.
    pub ctime_s: i64,
    /// `st_ctime`, nanoseconds.
    pub ctime_ns: i64,
    /// `st_mode`, file type and permission bits together.
    pub mode: u32,
    /// `st_uid`.
    pub uid: u32,
}

impl Identity {
    /// The identity `metadata` describes.
    #[must_use]
    pub fn of(metadata: &Metadata) -> Self {
        Self {
            dev: metadata.dev(),
            ino: metadata.ino(),
            size: metadata.size(),
            ctime_s: metadata.ctime(),
            ctime_ns: metadata.ctime_nsec(),
            mode: metadata.mode(),
            uid: metadata.uid(),
        }
    }

    /// The identity a `stat(2)` or `lstat(2)` result describes.
    ///
    /// # Errors
    ///
    /// [`io::Error`] of kind `InvalidData` when a field is out of range (a negative
    /// length, a nanosecond count that does not fit): no real object has one.
    pub fn of_stat(stat: &Stat) -> io::Result<Self> {
        let invalid = |what: &str| io::Error::new(io::ErrorKind::InvalidData, what.to_owned());
        Ok(Self {
            dev: stat.st_dev,
            ino: stat.st_ino,
            size: u64::try_from(stat.st_size).map_err(|_| invalid("its st_size is negative"))?,
            ctime_s: stat.st_ctime,
            ctime_ns: i64::try_from(stat.st_ctime_nsec)
                .map_err(|_| invalid("its st_ctime is out of range"))?,
            mode: stat.st_mode,
            uid: stat.st_uid,
        })
    }

    /// Whether `now` is the same object (device and inode).
    #[must_use]
    pub fn same_object(&self, now: &Self) -> bool {
        self.dev == now.dev && self.ino == now.ino
    }

    /// Whether the record's file type is a regular file.
    #[must_use]
    pub fn is_file(&self) -> bool {
        FileType::from_raw_mode(self.mode).is_file()
    }

    /// Whether the record's file type is a directory.
    #[must_use]
    pub fn is_dir(&self) -> bool {
        FileType::from_raw_mode(self.mode).is_dir()
    }

    /// The same change time, to the nanosecond.
    fn same_ctime(&self, now: &Self) -> bool {
        self.ctime_s == now.ctime_s && self.ctime_ns == now.ctime_ns
    }

    /// The first identity field that differs from `now`, with its reason, or `None`
    /// when `now` is the same object, unchanged.
    #[must_use]
    pub fn changed(&self, now: &Self) -> Option<&'static str> {
        if !self.same_object(now) {
            Some("the file is a different one (device or inode)")
        } else if self.size != now.size {
            Some("its length changed")
        } else if !self.same_ctime(now) {
            Some("its contents or metadata changed (ctime)")
        } else if self.mode != now.mode || self.uid != now.uid {
            Some("its mode or owner changed")
        } else {
            None
        }
    }
}

/// The first identity field of a symbolic link that differs, or `None` when the two
/// are the same link, or both are not links. A link's own mode is always `777`, so
/// its mode is not compared: what it names is judged by the object.
#[must_use]
pub fn link_changed(recorded: Option<&Identity>, now: Option<&Identity>) -> Option<&'static str> {
    match (recorded, now) {
        (None, None) => None,
        (Some(_), None) => Some("it was a symbolic link and is not"),
        (None, Some(_)) => Some("it was not a symbolic link and is one now"),
        (Some(was), Some(is)) => (!was.same_object(is)
            || was.size != is.size
            || !was.same_ctime(is)
            || was.uid != is.uid)
            .then_some("the symbolic link itself was replaced or retargeted"),
    }
}

/// What a pinned path names when it was recorded: the object, and the symbolic
/// link at the path when it was one.
#[derive(Debug, Clone)]
pub struct Pin {
    path: PathBuf,
    file: Identity,
    link: Option<Identity>,
}

/// Why a pin no longer holds.
#[derive(Debug)]
pub enum VerifyError {
    /// The path could not be stat'ed (a dangling link included).
    Io(io::Error),
    /// The path names something else now; the reason names the field that differs.
    Changed(&'static str),
}

impl Pin {
    /// Records `path`: the object it names, and the link at `path` when it is one.
    ///
    /// # Errors
    ///
    /// [`io::Error`] when the path cannot be stat'ed or lstat'ed, or a field is out
    /// of range (see [`Identity::of_stat`]).
    pub fn record(path: &Path) -> io::Result<Self> {
        let file = identity_of(path)?;
        let link = link_of(path)?;
        Ok(Self {
            path: path.to_path_buf(),
            file,
            link,
        })
    }

    /// The path the record was taken from.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The identity of the object the path named at record time.
    #[must_use]
    pub fn file(&self) -> &Identity {
        &self.file
    }

    /// The identity of the link at the path at record time, `None` for a plain file.
    #[must_use]
    pub fn link(&self) -> Option<&Identity> {
        self.link.as_ref()
    }

    /// Stats the path again. The link is compared first, so a swapped or retargeted
    /// link is named as such and not as a change to the file it used to name.
    ///
    /// # Errors
    ///
    /// [`VerifyError::Changed`] with the first field that differs, or
    /// [`VerifyError::Io`] when the path can no longer be stat'ed.
    pub fn verify(&self) -> Result<(), VerifyError> {
        let link_now = link_of(&self.path).map_err(VerifyError::Io)?;
        if let Some(reason) = link_changed(self.link.as_ref(), link_now.as_ref()) {
            return Err(VerifyError::Changed(reason));
        }
        let now = identity_of(&self.path).map_err(VerifyError::Io)?;
        match self.file.changed(&now) {
            None => Ok(()),
            Some(reason) => Err(VerifyError::Changed(reason)),
        }
    }
}

/// The identity of the object `path` names (`stat`, so a link is followed).
fn identity_of(path: &Path) -> io::Result<Identity> {
    let stat = rustix::fs::stat(path).map_err(io::Error::from)?;
    Identity::of_stat(&stat)
}

/// The identity of the link at `path` (`lstat`), `None` when `path` is not a link.
fn link_of(path: &Path) -> io::Result<Option<Identity>> {
    let stat = rustix::fs::lstat(path).map_err(io::Error::from)?;
    if FileType::from_raw_mode(stat.st_mode).is_symlink() {
        Identity::of_stat(&stat).map(Some)
    } else {
        Ok(None)
    }
}
