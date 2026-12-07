//! The identity a pinned file is started with, and the rules that admit it (ADR-0018
//! point 4, R7).
//!
//! The record and its comparison are `blastit_sys::pin` ([`Pin`](blastit_sys::pin::Pin)
//! over [`Identity`](blastit_sys::pin::Identity)), the same types the PHP view's
//! entry pin is built from. What is this crate's own stays here: the mode rule of each
//! pinned file ([`WriteRule`]), the owner rule on the file and on the link it names
//! ([`admit`], [`admit_link`]), and the [`NodeError`] each refusal and replacement is
//! reported as. A replaced file is a [`NodeError::Replaced`], never a silent reload.
//!
//! A file a load reads is copied into a sealed memory file from the descriptor the
//! boot verified ([`Pin::sealed_copy`]), so the path it came from is not read again.

use std::io;
use std::os::fd::OwnedFd;
use std::path::Path;

use blastit_sys::child::Privileges;
use blastit_sys::node_binary::binary_refusal;
use blastit_sys::pin::{Identity, Pin as SharedPin, PinnedKind, VerifyError, owner_clause};

use crate::error::NodeError;

/// One pinned object: the shared record of its path, and the `what` a refusal names it by.
#[derive(Debug, Clone)]
pub struct Pin {
    what: &'static str,
    inner: SharedPin,
}

/// Who may write a pinned file besides its owner, under `DropTo` (R7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteRule {
    /// Neither the group nor other may write it: the shim and the entry.
    GroupAndOther,
    /// The `node` binary: only root may write it, so a group write is admitted
    /// when the group is root's, and an access ACL is refused (`blastit_sys::node_binary`).
    Binary,
}

impl Pin {
    /// Admits `path` as a regular file whose mode fits `rule` under `privileges` and
    /// whose owner passes the owner rule, and records its identity. A symbolic link
    /// is admitted when the link's own owner passes the same owner rule, and its
    /// target by the rule above.
    ///
    /// `init_uid` is this boot's effective uid, read once by the caller.
    ///
    /// # Errors
    ///
    /// [`NodeError::Io`] when the file cannot be stat'ed (a dangling link included),
    /// and [`NodeError::Refused`] when it is not a regular file, is writable by
    /// someone `rule` does not allow, or is owned by a uid that is neither root nor
    /// `init_uid`, or when the link itself is owned by such a uid (see [`admit`]).
    pub fn record(
        what: &'static str,
        path: &Path,
        privileges: Privileges,
        rule: WriteRule,
        init_uid: u32,
    ) -> Result<Self, NodeError> {
        let inner = SharedPin::record(path).map_err(|source| io_error(what, path, source))?;
        // The link is judged by its own owner first, as `record_entry` does: a link
        // names whatever its owner chose, so its owner is the first thing to refuse.
        if let Some(link) = inner.link() {
            admit_link(what, path, link, init_uid)?;
        }
        admit(what, path, inner.file(), privileges, rule, init_uid)?;
        Ok(Self { what, inner })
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
        self.inner.verify().map_err(|err| match err {
            VerifyError::Io(source) => io_error(self.what, self.inner.path(), source),
            VerifyError::Changed(reason) => self.replaced(reason),
        })
    }

    /// A sealed in-memory copy of the object this pin recorded, taken from the descriptor
    /// the copy opens and judges (`blastit_sys::pin::seal_held`). `name` labels the memory
    /// file. The path is never read again after the copy.
    ///
    /// # Errors
    ///
    /// [`NodeError::Replaced`] when the object is no longer the one recorded, or
    /// [`NodeError::Io`] when a system call fails.
    pub fn sealed_copy(&self, name: &str) -> Result<OwnedFd, NodeError> {
        blastit_sys::pin::seal_held(&self.inner, name).map_err(|err| match err {
            VerifyError::Io(source) => io_error(self.what, self.inner.path(), source),
            VerifyError::Changed(reason) => self.replaced(reason),
        })
    }

    /// The device and inode the record holds, for an open that must match them.
    #[must_use]
    pub fn identity(&self) -> (u64, u64) {
        let file = self.inner.file();
        (file.dev, file.ino)
    }

    fn replaced(&self, reason: &'static str) -> NodeError {
        NodeError::Replaced {
            what: self.what,
            path: self.inner.path().to_path_buf(),
            reason: reason.to_owned(),
        }
    }
}

fn io_error(what: &'static str, path: &Path, source: io::Error) -> NodeError {
    NodeError::Io {
        what,
        path: path.to_path_buf(),
        source,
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
/// rule for a shim or an entry. Production refuses such a file; `dev` and `check`
/// only advise (see `admit`). The `node` binary has its own rule, in
/// `blastit_sys::node_binary`.
#[must_use]
pub const fn group_or_other_writable(mode: u32) -> bool {
    mode & 0o022 != 0
}

/// The refusal a group- or other-writable object gets under `DropTo`, with its fix.
fn writable_refusal(path: &Path, recorded: &Identity) -> String {
    format!(
        "is group- or other-writable (mode {:o}, owned by uid {}). Fix: chmod go-w {}.",
        recorded.mode & 0o7777,
        recorded.uid,
        path.display()
    )
}

/// The mode and owner rule (R7) for one pinned file: a regular file, writable only as
/// `rule` allows under `DropTo`, and owned by root or by `init_uid`.
///
/// The owner half is the shared rule in `blastit_sys::pin` (`owner_clause`), the same
/// for every route uid: a file owned by a route's uid is refused for every slot. The
/// mode half is the one exception to "the owner rule is the same for every file": the
/// `node` binary keeps its own mode rule (`WriteRule::Binary`, #476), and its owner is
/// judged by the same owner rule.
///
/// Under [`Privileges::Shared`] the view runs as this boot's own uid, so the mode
/// check is skipped: the stage-0 gate prints the advisory for a shim or an entry, and
/// the owner and identity rules still refuse. Production (`DropTo`) refuses a mode its
/// rule does not admit.
///
/// # Errors
///
/// [`NodeError::Refused`] with the reason and the fix, or [`NodeError::Io`] when the
/// binary's rule cannot read the file to judge it.
pub fn admit(
    what: &'static str,
    path: &Path,
    recorded: &Identity,
    privileges: Privileges,
    rule: WriteRule,
    init_uid: u32,
) -> Result<(), NodeError> {
    if !recorded.is_file() {
        return Err(refuse(what, path, "is not a regular file".to_owned()));
    }
    if privileges != Privileges::Shared
        && let Some(reason) = write_refusal(what, path, recorded, rule)?
    {
        return Err(refuse(what, path, reason));
    }
    match owner_clause(path, PinnedKind::File, recorded.uid, init_uid) {
        Some(reason) => Err(refuse(what, path, reason)),
        None => Ok(()),
    }
}

/// The write refusal `rule` gives under `DropTo`, or `None` when it admits the file.
/// The binary's rule reads the file itself (its ACL is an attribute, not a mode).
fn write_refusal(
    what: &'static str,
    path: &Path,
    recorded: &Identity,
    rule: WriteRule,
) -> Result<Option<String>, NodeError> {
    match rule {
        WriteRule::GroupAndOther => {
            Ok(group_or_other_writable(recorded.mode).then(|| writable_refusal(path, recorded)))
        }
        WriteRule::Binary => binary_refusal(path).map_err(|source| NodeError::Io {
            what,
            path: path.to_path_buf(),
            source,
        }),
    }
}

/// The owner rule for a symbolic link: the same owner rule as every pinned path,
/// judged on the link's own owner, with no mode check (a link's mode is always `777`,
/// and what it names is judged by [`admit`]). A view uid that owns a link is refused
/// whatever it names.
fn admit_link(
    what: &'static str,
    path: &Path,
    link: &Identity,
    init_uid: u32,
) -> Result<(), NodeError> {
    match owner_clause(path, PinnedKind::Link, link.uid, init_uid) {
        Some(reason) => Err(refuse(what, path, reason)),
        None => Ok(()),
    }
}
