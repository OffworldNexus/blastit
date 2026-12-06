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
//! The bootstrap directory is pinned the same way ([`Pin::record_folder`]), and a
//! `DropTo` boot judges every folder from its scratch up to `/` once
//! ([`admit_scratch_chain`]): a folder the view uid can write is a folder whose
//! contents it can swap.

use std::io;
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
    /// Neither the group nor other may write it: the shim, the bootstrap, the
    /// upgrade and accounting modules, and the entry.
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

    /// Admits `path` as a directory and records its identity: the same record and the
    /// same owner rule as [`Pin::record`], with the folder's own noun in a refusal. The
    /// bootstrap directory is the one folder a boot pins; under `DropTo` a directory
    /// that is group- or other-writable is refused, as a shim or an entry is.
    ///
    /// # Errors
    ///
    /// As [`Pin::record`], and [`NodeError::Refused`] when `path` is not a directory.
    pub fn record_folder(
        what: &'static str,
        path: &Path,
        privileges: Privileges,
        init_uid: u32,
    ) -> Result<Self, NodeError> {
        let inner = SharedPin::record(path).map_err(|source| io_error(what, path, source))?;
        if let Some(link) = inner.link() {
            admit_link(what, path, link, init_uid)?;
        }
        admit_folder(what, path, inner.file(), privileges, init_uid)?;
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

    /// The device and inode the record holds, for an open that must match them.
    #[must_use]
    pub fn identity(&self) -> (u64, u64) {
        let file = self.inner.file();
        (file.dev, file.ino)
    }

    /// The path the record was taken from.
    #[must_use]
    pub fn path(&self) -> &Path {
        self.inner.path()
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
/// rule for a shim, a bootstrap or an entry. Production refuses such a file; `dev`
/// and `check` only advise (see `admit`). The `node` binary has its own rule, in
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

/// The directory rule: a directory, not group- or other-writable under `DropTo`, and
/// owned by root or by `init_uid` (the same owner rule as a file, with the folder's
/// noun in the refusal).
fn admit_folder(
    what: &'static str,
    path: &Path,
    recorded: &Identity,
    privileges: Privileges,
    init_uid: u32,
) -> Result<(), NodeError> {
    if !recorded.is_dir() {
        return Err(refuse(what, path, "is not a directory".to_owned()));
    }
    if privileges != Privileges::Shared && group_or_other_writable(recorded.mode) {
        return Err(refuse(what, path, writable_refusal(path, recorded)));
    }
    match owner_clause(path, PinnedKind::Folder, recorded.uid, init_uid) {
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

/// The folders from `scratch` up to `/` must not be writable by `view_uid`, the uid a
/// `DropTo` boot runs its views as (`#354`).
///
/// A view that can write a folder on that chain can rename the scratch or a folder
/// above it, and so swap the bootstrap that `node` loads. The view's only group is the
/// same number (`drop_privileges` sets `setresgid(uid, uid, uid)`), so a group write
/// counts only on a folder whose group is `view_uid`; an other write counts everywhere;
/// and a folder the view uid owns is refused whatever its mode, because its owner may
/// chmod it.
///
/// # Errors
///
/// [`NodeError::Refused`] naming the first folder the view uid can write, its owner and
/// the `chmod` or `chown` that fixes it, or [`NodeError::Io`] when a folder cannot be
/// stat'ed.
pub fn admit_scratch_chain(scratch: &Path, view_uid: u32) -> Result<(), NodeError> {
    for dir in scratch.ancestors() {
        let stat = rustix::fs::stat(dir).map_err(|err| io_error("scratch", dir, err.into()))?;
        if let Some(reason) = scratch_refusal(dir, stat.st_mode, stat.st_uid, stat.st_gid, view_uid)
        {
            return Err(refuse("scratch", dir, reason));
        }
    }
    Ok(())
}

/// The verdict on one folder of a `DropTo` scratch chain: the refusal the view uid's
/// write access to `dir` gives, or `None` when that uid cannot write it. A pure function
/// of the folder's `mode`, `owner` and `gid` and the view uid, so every branch is a table
/// case (the unit tests below), with no host group membership in the way.
#[must_use]
pub fn scratch_refusal(
    dir: &Path,
    mode: u32,
    owner: u32,
    gid: u32,
    view_uid: u32,
) -> Option<String> {
    let perms = mode & 0o7777;
    if owner == view_uid {
        Some(format!(
            "is owned by uid {view_uid}, the uid its views run as, which may chmod and rename what is in it. Fix: chown root {}.",
            dir.display()
        ))
    } else if mode & 0o002 != 0 && mode & 0o1000 != 0 {
        // A sticky folder (`/tmp`, a shared drop box) stays writable by its users whatever
        // its other-write bit says: `chmod o-w` would break the host, so the fix is a
        // different place for the data.
        Some(format!(
            "is a sticky folder that uid {view_uid} can write (mode {perms:o}, owned by uid {owner}), so chmod cannot fix it. Fix: point the data directory under a folder that root owns and no other user can write, such as /var/lib/blastit."
        ))
    } else if mode & 0o002 != 0 {
        Some(format!(
            "is other-writable by uid {view_uid}, the uid its views run as (mode {perms:o}, owned by uid {owner}). Fix: chmod o-w {}.",
            dir.display()
        ))
    } else if mode & 0o020 != 0 && gid == view_uid {
        Some(format!(
            "is group-writable by group {view_uid}, the group its views run as (mode {perms:o}, owned by uid {owner}). Fix: chmod g-w {}.",
            dir.display()
        ))
    } else {
        None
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

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::scratch_refusal;

    const DIR: &str = "/srv/data";

    fn verdict(mode: u32, owner: u32, gid: u32) -> Option<String> {
        scratch_refusal(Path::new(DIR), mode, owner, gid, 27)
    }

    #[test]
    fn a_folder_the_view_uid_owns_is_refused_whatever_its_mode() {
        let reason = verdict(0o755, 27, 1000);
        assert!(
            reason.as_deref().is_some_and(
                |r| r.contains("is owned by uid 27") && r.contains("chown root /srv/data")
            ),
            "{reason:?}"
        );
    }

    #[test]
    fn a_group_writable_folder_in_the_views_group_is_refused() {
        let reason = verdict(0o770, 1000, 27);
        assert!(
            reason.as_deref().is_some_and(|r| {
                r.contains("is group-writable by group 27")
                    && r.contains("(mode 770, owned by uid 1000)")
                    && r.contains("chmod g-w /srv/data")
            }),
            "{reason:?}"
        );
    }

    #[test]
    fn a_group_writable_folder_in_another_group_is_admitted() {
        assert_eq!(verdict(0o770, 1000, 1000), None);
    }

    #[test]
    fn a_group_write_bit_the_view_group_lacks_is_not_a_refusal_on_its_own() {
        assert_eq!(verdict(0o750, 1000, 27), None);
    }

    #[test]
    fn an_other_writable_folder_names_chmod_o_w() {
        let reason = verdict(0o777, 1000, 1000);
        assert!(
            reason.as_deref().is_some_and(
                |r| r.contains("is other-writable") && r.contains("chmod o-w /srv/data")
            ),
            "{reason:?}"
        );
    }

    #[test]
    fn a_sticky_folder_is_named_as_unfixable_by_chmod() {
        let reason = verdict(0o1777, 0, 0);
        assert_eq!(
            reason.as_deref(),
            Some(
                "is a sticky folder that uid 27 can write (mode 1777, owned by uid 0), so chmod cannot fix it. Fix: point the data directory under a folder that root owns and no other user can write, such as /var/lib/blastit."
            )
        );
    }

    #[test]
    fn a_clean_folder_is_admitted() {
        assert_eq!(verdict(0o755, 0, 0), None);
    }
}
