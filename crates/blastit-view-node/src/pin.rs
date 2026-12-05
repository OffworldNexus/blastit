//! The identity a pinned file is started with, and the ownership rule that
//! admits it (ADR-0018 point 4, R7).
//!
//! A [`Pin`] records `stat` at boot. [`Pin::verify`] stats the path again before
//! the view is used, and any difference in device, inode, size, change time,
//! mode or owner is a replacement. `st_ctime` is the field that catches an
//! in-place rewrite with the same size: a `chmod` or a `write` moves it, and
//! nothing a user process can set moves it back.

use std::io;
use std::path::{Path, PathBuf};

use blastit_sys::child::Privileges;
use rustix::fs::{FileType, Stat, stat};
use rustix::process::geteuid;

use crate::error::NodeError;

/// One pinned object: its path and the identity it had when it was admitted.
#[derive(Debug, Clone)]
pub struct Pin {
    what: &'static str,
    path: PathBuf,
    recorded: Stat,
}

impl Pin {
    /// Admits `path` as a regular file whose owner and mode fit `privileges`, and
    /// records its identity.
    ///
    /// # Errors
    ///
    /// [`NodeError::Io`] when the file cannot be stat'ed, and
    /// [`NodeError::Refused`] when it is not a regular file, is writable by a
    /// group or other, or is owned by the wrong uid (see [`admit`]).
    pub fn record(
        what: &'static str,
        path: &Path,
        privileges: Privileges,
    ) -> Result<Self, NodeError> {
        let recorded = read(what, path)?;
        admit(what, path, &recorded, privileges)?;
        Ok(Self {
            what,
            path: path.to_path_buf(),
            recorded,
        })
    }

    /// Stats the path again and refuses any change since the record.
    ///
    /// # Errors
    ///
    /// [`NodeError::Replaced`] naming the first field that differs, or
    /// [`NodeError::Io`] when the path can no longer be stat'ed at all.
    pub fn verify(&self) -> Result<(), NodeError> {
        let now = read(self.what, &self.path)?;
        match changed_field(&self.recorded, &now) {
            None => Ok(()),
            Some(reason) => Err(NodeError::Replaced {
                what: self.what,
                path: self.path.clone(),
                reason: reason.to_owned(),
            }),
        }
    }

    /// The device and inode the record holds, for an open that must match them.
    #[must_use]
    pub fn identity(&self) -> (u64, u64) {
        (self.recorded.st_dev, self.recorded.st_ino)
    }

    /// The path the record was taken from.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

fn read(what: &'static str, path: &Path) -> Result<Stat, NodeError> {
    stat(path).map_err(|errno| NodeError::Io {
        what,
        path: path.to_path_buf(),
        source: io::Error::from(errno),
    })
}

/// Whether a mode lets a group or other write the file: the mode half of the R7
/// rule. Production refuses such a file; `dev` and `check` only advise (see
/// `admit`).
#[must_use]
pub const fn group_or_other_writable(mode: u32) -> bool {
    mode & 0o022 != 0
}

/// The ownership and mode rule (R7): a regular file, not writable by a group or
/// other, and owned by a uid other than the view's.
///
/// Under [`Privileges::Shared`] the view runs as this boot's own uid, so the
/// owner that the rule allows is that uid. The single-uid simulation of `dev` is
/// the one place the two uids are the same, and the rule says so instead of
/// refusing every file. `Shared` also admits a group- or other-writable file:
/// the stage-0 gate prints that as one advisory line, and the owner and identity
/// rules still refuse. Production (`DropTo`) refuses it as before.
///
/// # Errors
///
/// [`NodeError::Refused`] with the reason and the fix.
pub fn admit(
    what: &'static str,
    path: &Path,
    recorded: &Stat,
    privileges: Privileges,
) -> Result<(), NodeError> {
    let refuse = |reason: String| NodeError::Refused {
        what,
        path: path.to_path_buf(),
        reason,
    };
    if !FileType::from_raw_mode(recorded.st_mode).is_file() {
        return Err(refuse("is not a regular file".to_owned()));
    }
    if group_or_other_writable(recorded.st_mode) && privileges != Privileges::Shared {
        return Err(refuse(format!(
            "is group- or other-writable (mode {:o}); run chmod go-w",
            recorded.st_mode & 0o7777
        )));
    }
    match privileges {
        Privileges::DropTo(uid) if recorded.st_uid == uid => Err(refuse(format!(
            "is owned by the view's uid {uid}; a view must not own what it runs, so chown it to the install user"
        ))),
        Privileges::DropTo(_) => Ok(()),
        Privileges::Shared => {
            let boot = geteuid().as_raw();
            if recorded.st_uid == boot {
                Ok(())
            } else {
                Err(refuse(format!(
                    "is owned by uid {}, not by this boot's uid {boot}; chown it to that uid",
                    recorded.st_uid
                )))
            }
        }
    }
}

/// The first identity field that differs, or `None` when the two are the same.
fn changed_field(recorded: &Stat, now: &Stat) -> Option<&'static str> {
    if recorded.st_dev != now.st_dev || recorded.st_ino != now.st_ino {
        Some("the file is a different one (device or inode)")
    } else if recorded.st_size != now.st_size {
        Some("its length changed")
    } else if recorded.st_ctime != now.st_ctime || recorded.st_ctime_nsec != now.st_ctime_nsec {
        Some("its contents or metadata changed (ctime)")
    } else if recorded.st_mode != now.st_mode || recorded.st_uid != now.st_uid {
        Some("its mode or owner changed")
    } else {
        None
    }
}
