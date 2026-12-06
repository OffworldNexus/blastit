//! The identity a pinned file is started with, and the ownership rule that
//! admits it (ADR-0018 point 4, R7).
//!
//! A [`Pin`] records `stat` at boot. [`Pin::verify`] stats the path again before
//! the view is used, and any difference in device, inode, size, change time,
//! mode or owner is a replacement. `st_ctime` is the field that catches an
//! in-place rewrite with the same size: a `chmod` or a `write` moves it, and
//! nothing a user process can set moves it back.
//!
//! `stat` follows links, so a pinned path that is a symbolic link is also judged
//! as a link (`lstat`). The owner rule applies to the link inode, and the link's
//! identity is re-checked before the target's: a link names whatever its owner
//! chose, so its owner is held to the same rule as the file it names (#394).

use std::io;
use std::path::{Path, PathBuf};

use blastit_sys::child::Privileges;
use rustix::fs::{FileType, Stat, lstat, stat};
use rustix::io::Errno;
use rustix::process::geteuid;

use crate::error::NodeError;

/// One pinned object: its path and the identity it had when it was admitted.
#[derive(Debug, Clone)]
pub struct Pin {
    what: &'static str,
    path: PathBuf,
    /// The identity of what `path` names (`stat`).
    recorded: Stat,
    /// The identity of the link itself (`lstat`) when `path` was a symbolic link
    /// at boot; `None` for a plain file.
    link: Option<Stat>,
}

impl Pin {
    /// Admits `path` as a regular file whose owner and mode fit `privileges`, and
    /// records its identity. A symbolic link is admitted when the link's owner fits
    /// `privileges` by the same rule, and its target by the rule above.
    ///
    /// # Errors
    ///
    /// [`NodeError::Io`] when the file cannot be stat'ed (a dangling link
    /// included), and [`NodeError::Refused`] when it is not a regular file, is
    /// writable by a group or other, or is owned by the wrong uid, or when the
    /// link itself is owned by the wrong uid (see [`admit`]).
    pub fn record(
        what: &'static str,
        path: &Path,
        privileges: Privileges,
    ) -> Result<Self, NodeError> {
        let recorded = read(what, path)?;
        admit(what, path, &recorded, privileges)?;
        let link = link_of(what, path)?;
        if let Some(link) = &link {
            admit_link(what, path, link, privileges)?;
        }
        Ok(Self {
            what,
            path: path.to_path_buf(),
            recorded,
            link,
        })
    }

    /// Stats the path again and refuses any change since the record. The link is
    /// compared first: a swapped or retargeted link is named as such, not as a
    /// change to the file it used to name.
    ///
    /// # Errors
    ///
    /// [`NodeError::Replaced`] naming the first field that differs, or
    /// [`NodeError::Io`] when the path can no longer be stat'ed at all.
    pub fn verify(&self) -> Result<(), NodeError> {
        let link_now = link_of(self.what, &self.path)?;
        if let Some(reason) = link_changed(self.link.as_ref(), link_now.as_ref()) {
            return Err(self.replaced(reason));
        }
        let now = read(self.what, &self.path)?;
        match changed_field(&self.recorded, &now) {
            None => Ok(()),
            Some(reason) => Err(self.replaced(reason)),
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

    fn replaced(&self, reason: &'static str) -> NodeError {
        NodeError::Replaced {
            what: self.what,
            path: self.path.clone(),
            reason: reason.to_owned(),
        }
    }
}

fn read(what: &'static str, path: &Path) -> Result<Stat, NodeError> {
    stat(path).map_err(|errno| io_error(what, path, errno))
}

/// The link's own identity when `path` is a symbolic link, `None` for anything else.
fn link_of(what: &'static str, path: &Path) -> Result<Option<Stat>, NodeError> {
    let link = lstat(path).map_err(|errno| io_error(what, path, errno))?;
    Ok(FileType::from_raw_mode(link.st_mode)
        .is_symlink()
        .then_some(link))
}

fn io_error(what: &'static str, path: &Path, errno: Errno) -> NodeError {
    NodeError::Io {
        what,
        path: path.to_path_buf(),
        source: io::Error::from(errno),
    }
}

fn refuse(what: &'static str, path: &Path, reason: String) -> NodeError {
    NodeError::Refused {
        what,
        path: path.to_path_buf(),
        reason,
    }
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
    if !FileType::from_raw_mode(recorded.st_mode).is_file() {
        return Err(refuse(what, path, "is not a regular file".to_owned()));
    }
    if group_or_other_writable(recorded.st_mode) && privileges != Privileges::Shared {
        return Err(refuse(
            what,
            path,
            format!(
                "is group- or other-writable (mode {:o}); run chmod go-w",
                recorded.st_mode & 0o7777
            ),
        ));
    }
    match owner_refusal(recorded, privileges) {
        Some(reason) => Err(refuse(what, path, reason)),
        None => Ok(()),
    }
}

/// The owner rule for a symbolic link: the same rule as its target's owner, with
/// no mode check (a link's mode is always `777`, and what it names is judged by
/// [`admit`]).
fn admit_link(
    what: &'static str,
    path: &Path,
    link: &Stat,
    privileges: Privileges,
) -> Result<(), NodeError> {
    match owner_refusal(link, privileges) {
        Some(reason) => Err(refuse(
            what,
            path,
            format!("is a symbolic link that {reason}"),
        )),
        None => Ok(()),
    }
}

/// The owner half of R7 for one inode: `None` when `privileges` admit its owner,
/// or the reason (the fix included) when they do not.
fn owner_refusal(inode: &Stat, privileges: Privileges) -> Option<String> {
    match privileges {
        Privileges::DropTo(uid) if inode.st_uid == uid => Some(format!(
            "is owned by the view's uid {uid}; a view must not own what it runs, so chown it to the install user"
        )),
        Privileges::DropTo(_) => None,
        Privileges::Shared => {
            let boot = geteuid().as_raw();
            (inode.st_uid != boot).then(|| {
                format!(
                    "is owned by uid {}, not by this boot's uid {boot}; chown it to that uid",
                    inode.st_uid
                )
            })
        }
    }
}

/// The same device and inode: the same object.
fn same_inode(recorded: &Stat, now: &Stat) -> bool {
    recorded.st_dev == now.st_dev && recorded.st_ino == now.st_ino
}

/// The same change time, to the nanosecond.
fn same_ctime(recorded: &Stat, now: &Stat) -> bool {
    recorded.st_ctime == now.st_ctime && recorded.st_ctime_nsec == now.st_ctime_nsec
}

/// Whether `now` differs from `recorded` in any field a link is judged by: its
/// object, its length, its change time or its owner.
fn identity_differs(recorded: &Stat, now: &Stat) -> bool {
    !same_inode(recorded, now)
        || recorded.st_size != now.st_size
        || !same_ctime(recorded, now)
        || recorded.st_uid != now.st_uid
}

/// The first identity field of the link that differs, or `None` when the two are
/// the same link, or both are not links.
fn link_changed(recorded: Option<&Stat>, now: Option<&Stat>) -> Option<&'static str> {
    match (recorded, now) {
        (None, None) => None,
        (Some(_), None) => Some("it was a symbolic link and is not"),
        (None, Some(_)) => Some("it was not a symbolic link and is one now"),
        (Some(was), Some(is)) => identity_differs(was, is)
            .then_some("the symbolic link itself was replaced or retargeted"),
    }
}

/// The first identity field that differs, or `None` when the two are the same. Each
/// field keeps its own reason; the field comparisons are the helpers above.
fn changed_field(recorded: &Stat, now: &Stat) -> Option<&'static str> {
    if !same_inode(recorded, now) {
        Some("the file is a different one (device or inode)")
    } else if recorded.st_size != now.st_size {
        Some("its length changed")
    } else if !same_ctime(recorded, now) {
        Some("its contents or metadata changed (ctime)")
    } else if recorded.st_mode != now.st_mode || recorded.st_uid != now.st_uid {
        Some("its mode or owner changed")
    } else {
        None
    }
}
