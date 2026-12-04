//! The sticky-bit and path-selection rules of the visibility checks: which
//! entries a sticky directory protects, which directories sit above an entry,
//! and which paths a read or execute question asks about.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use super::types::{DroppedTo, Target};
use super::wire::cstring;

/// Whether a sticky directory's child is one a dropped-to uid cannot replace.
///
/// The sticky bit stops unlinking or renaming an entry the caller does not own,
/// so a child owned by anybody a view uid is *not* is protected: root, init, or
/// whichever user a deployment installed its code as. A child that is not there
/// is not — a sticky directory lets a *new* name through — and neither is one
/// owned by a uid blastit drops to, which may rename its own entry.
fn sticky_child_is_safe(child: &Path, uid: u32, dropped: &DroppedTo) -> bool {
    let Ok(metadata) = std::fs::metadata(child) else {
        return false;
    };
    let owner = metadata.uid();
    owner != uid && !dropped.uids.contains(&owner)
}

/// The same for a [`Target`]'s child, which may be missing: a sticky directory
/// lets a *new* name through, so there is nothing there to protect.
///
/// `owner` is the owner of the sticky directory itself, and it comes first
/// because POSIX gives that uid the right to rename or delete *any* entry in it:
/// a sticky directory a uid blastit drops to owns protects nothing at all.
pub(super) fn sticky_protects(
    owner: u32,
    child: &Option<PathBuf>,
    uid: u32,
    dropped: &DroppedTo,
) -> bool {
    if dropped.uids.contains(&owner) {
        return false;
    }
    match child {
        Some(child) => sticky_child_is_safe(child, uid, dropped),
        None => false,
    }
}

/// The same, for every uid blastit drops to: the fallback's exemption holds
/// only when no dropped-to uid can take the entry over.
#[cfg_attr(not(feature = "python"), allow(dead_code))]
pub(super) fn sticky_protects_for_all(
    owner: u32,
    child: &Option<PathBuf>,
    dropped: &DroppedTo,
) -> bool {
    if dropped.uids.contains(&owner) {
        return false;
    }
    let Some(child) = child else {
        return false;
    };
    let Ok(metadata) = std::fs::metadata(child) else {
        return false;
    };
    !dropped.uids.contains(&metadata.uid())
}

/// The first directory above `path` a dropped-to uid could not pass, as a depth.
///
/// Runs in the child, after the drop, so the answer is the kernel's.
pub(super) fn first_blocking_ancestor(path: &Path) -> usize {
    let ancestors: Vec<PathBuf> = path.ancestors().skip(1).map(Path::to_path_buf).collect();
    for (at, ancestor) in ancestors.iter().enumerate().rev() {
        let Some(name) = cstring(ancestor) else {
            continue;
        };
        // SAFETY: as above; an ancestor only has to be traversable.
        if unsafe { libc::access(name.as_ptr(), libc::X_OK) } != 0 {
            return at + 1;
        }
    }
    0
}

/// The read and execute questions of a list of paths: the paths themselves.
pub(super) fn targets_of(paths: &[PathBuf]) -> Vec<Target> {
    paths
        .iter()
        .map(|path| Target {
            path: path.clone(),
            child: None,
            entry: None,
        })
        .collect()
}

/// The write questions of a list of `sys.path` entries.
///
/// Every entry *and every directory above it up to `/`*, because a writable
/// directory above an entry is a way in: a uid that may write `/a` may `rmdir`
/// `/a/b` and put its own directory back. The entry itself comes first, then its
/// parents, and each parent carries the child below it — the one a sticky
/// directory would protect.
#[cfg_attr(not(feature = "python"), allow(dead_code))]
pub(super) fn targets_above(entries: &[PathBuf]) -> Vec<Target> {
    let mut targets = Vec::new();
    for entry in entries {
        let mut child: Option<PathBuf> = None;
        for (level, path) in std::iter::once(entry.clone())
            .chain(entry.ancestors().skip(1).map(Path::to_path_buf))
            .enumerate()
        {
            if path.as_os_str().is_empty() {
                break;
            }
            targets.push(Target {
                path: path.clone(),
                child: child.clone(),
                entry: if level == 0 {
                    None
                } else {
                    Some(entry.clone())
                },
            });
            child = Some(path);
        }
    }
    targets
}
