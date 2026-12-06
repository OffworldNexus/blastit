//! The facts about a path that the placement decision and the provenance
//! checks read: whether a file carries file capabilities, whether two paths
//! are one file, and whether another uid could replace a path (D6).

use std::collections::VecDeque;
use std::ffi::{CString, OsString};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

use super::EXEC;

/// Whether `path` carries file capabilities (`security.capability`, D6).
///
/// This is the attribute the kernel reads at an `execve` to grant the file's
/// permitted set; a child whose bounding set is empty cannot honour it, which is
/// why the boot refuses to point a child at such a file at all (B1, B2). The
/// path is followed (a symlink is as capable as its target, because the kernel
/// reads the resolved inode's attribute).
///
/// # Errors
///
/// Only the errnos that are *not* an answer. `ENODATA` is the ordinary "no
/// attribute"; `ENOTSUP` means this filesystem has no extended attributes at
/// all (`/proc`, a bare tmpfs), so nothing on it can carry file capabilities and
/// that is an answer too. Anything else — `EACCES` on a file we may not read,
/// `ENOENT` on one that is not there — is returned: a capability check that
/// cannot be made must not be read as "no capabilities".
pub fn has_file_caps(path: &Path) -> io::Result<bool> {
    let path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::other("a path cannot contain a NUL byte"))?;
    // SAFETY: `getxattr` takes a NUL-terminated path, a NUL-terminated name, a
    // buffer and its length; a null buffer of length zero asks for the size, and
    // it reads no memory we do not own.
    let size = unsafe {
        libc::getxattr(
            path.as_ptr(),
            c"security.capability".as_ptr(),
            std::ptr::null_mut(),
            0,
        )
    };
    if size >= 0 {
        return Ok(size > 0);
    }
    let err = io::Error::last_os_error();
    match caps_from_errno(err.raw_os_error()) {
        Some(caps) => Ok(caps),
        None => Err(io::Error::new(
            err.kind(),
            format!("{}: {err}", path.to_string_lossy()),
        )),
    }
}

/// What an `errno` from `getxattr` means for a capability check (D6).
///
/// `Some(false)` for the two that are an *answer* — `ENODATA` ("there is no
/// such attribute") and `ENOTSUP` ("this filesystem has no extended attributes
/// at all", so nothing on it can carry file capabilities) — and `None` for
/// everything else, which the caller surfaces as an error: an `EACCES` on a file
/// this process may not read, or an `ENOENT` on one that is not there, must not
/// be mistaken for "no capabilities".
pub fn caps_from_errno(errno: Option<i32>) -> Option<bool> {
    match errno {
        Some(libc::ENODATA) | Some(libc::ENOTSUP) => Some(false),
        _ => None,
    }
}

/// Whether two paths are the same file, symlinks followed (D6/B1).
///
/// The device and inode numbers, not the names: `python`, `python3`,
/// `python3.13` and a copy called `python3.13-init` can be the same file, a
/// symlink chain, or different files, and what the kernel grants at an `execve`
/// depends on the inode.
pub fn same_file(left: &Path, right: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (std::fs::metadata(left), std::fs::metadata(right)) {
        (Ok(left), Ok(right)) => left.dev() == right.dev() && left.ino() == right.ino(),
        _ => false,
    }
}

/// The facts about a path that decide whether another uid could replace it
/// (D6/B2): the owner and mode of the file it names, the directories above it
/// and above that file, and every symbolic link met on the way (#404).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facts {
    /// The uid that owns the file the path names, with every link followed.
    pub owner: u32,
    /// Whether that file is group- or other-writable.
    pub writable_by_others: bool,
    /// Whether any directory the path is reached through is group- or
    /// other-writable: the directories above the path as written, and the real
    /// directories above the file it names, which a link can lead through.
    pub directory_writable_by_others: bool,
    /// Every symbolic link on the way to the path, the path itself included, in
    /// the order the walk met them.
    pub links: Vec<Link>,
}

/// A symbolic link met on the way to a path (#404).
///
/// Only its owner is judged: a link's own mode is always `0777` and means
/// nothing, while its owner decides who may have named the file it points at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    /// The link, as the walk reached it.
    pub path: PathBuf,
    /// The uid that owns the link itself, not the file it names.
    pub owner: u32,
}

/// Reads [`Facts`] for `path`, following every symbolic link on the way.
///
/// A path is judged the way the kernel resolves it: each link is judged by its
/// owner, and each real directory the walk goes through is judged by its mode,
/// so a directory above a link's target counts even when the path as written
/// never names it.
///
/// # Errors
///
/// [`std::io::Error`] when the file or one of its directories cannot be
/// inspected, which is a path that cannot be checked and therefore cannot be
/// used. A path that does not exist is `NotFound`, as [`std::fs::metadata`]
/// reports it, and so is a name missing below a link's real directory: the
/// nearest directory that exists is the one to judge. A link that names nothing,
/// or a loop of links, is an error that is not `NotFound`, never a verdict.
pub fn facts_of(path: &Path) -> io::Result<Facts> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let found = walk_links(path)?;
    let metadata = std::fs::metadata(path)?;
    let mode = metadata.permissions().mode();
    // `S_IWGRP | S_IWOTH`: anybody but the owner may write it, so anybody but
    // the owner may replace the binary the children `execve`.
    let writable_by_others = mode & (0o020 | 0o002) != 0;
    let mut directory_writable_by_others = found.directory_writable_by_others;
    let mut directory = path.parent();
    while let Some(current) = directory {
        if traditional_exists(current) {
            let parent = std::fs::metadata(current)?;
            directory_writable_by_others |= parent.permissions().mode() & (0o020 | 0o002) != 0;
        }
        directory = current.parent();
    }
    Ok(Facts {
        owner: metadata.uid(),
        writable_by_others,
        directory_writable_by_others,
        links: found.links,
    })
}

/// What one walk of a path met (#404).
#[derive(Default)]
struct Walk {
    /// Every symbolic link on the way, in the order they were met.
    links: Vec<Link>,
    /// Whether a real directory the walk entered is group- or other-writable.
    directory_writable_by_others: bool,
}

impl Walk {
    /// Judges a real directory the walk goes through.
    fn enter(&mut self, directory: &Path) -> io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(directory)?.permissions().mode();
        self.directory_writable_by_others |= mode & (0o020 | 0o002) != 0;
        Ok(())
    }
}

/// The symbolic links one walk may follow before the path counts as a loop
/// (the kernel's own `MAXSYMLINKS`).
const MAX_LINKS: usize = 40;

/// One step of a walk: the root, a `..`, or a name still to resolve.
enum Step {
    Root,
    Parent,
    /// A name to resolve. `from_link` is set for a name that belongs to a link's
    /// target rather than to the path as written, so a name that does not exist
    /// there means the link names nothing.
    Name {
        name: OsString,
        from_link: bool,
    },
}

/// The steps a path, or a link's target (`from_link`), is made of.
fn steps(path: &Path, from_link: bool) -> Vec<Step> {
    path.components()
        .filter_map(|component| match component {
            Component::RootDir => Some(Step::Root),
            Component::ParentDir => Some(Step::Parent),
            Component::Normal(name) => Some(Step::Name {
                name: name.to_os_string(),
                from_link,
            }),
            Component::CurDir | Component::Prefix(_) => None,
        })
        .collect()
}

/// What a name that cannot be looked up means for `path` (#404).
///
/// Outside any link it is the ordinary error. Under a link there are two cases,
/// and they must not look alike to a caller. A name missing from the path as
/// written, once the link resolved to an existing directory, is `NotFound`: the
/// directory is not there *yet*, and the caller judges the nearest one that is,
/// which re-walks the link (`host::provenance`). A name missing from a link's own target is
/// a dangling link: it names nothing, which is an error and never a verdict.
fn missing_name(
    path: &Path,
    candidate: &Path,
    from_link: bool,
    linked: bool,
    err: io::Error,
) -> io::Error {
    if err.kind() != io::ErrorKind::NotFound || !linked {
        return err;
    }
    if from_link {
        io::Error::other(format!(
            "{} is reached through a symbolic link that names {}, which does not exist, so \
             the link is dangling ({err})",
            path.display(),
            candidate.display()
        ))
    } else {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "{} is not there yet: {} is missing below a symbolic link ({err})",
                path.display(),
                candidate.display()
            ),
        )
    }
}

/// Resolves `path` one component at a time, the way the kernel does, and
/// judges what it meets: the owner of every symbolic link (the path itself
/// included), and the mode of every real directory it enters, which covers the
/// directories above the link and the real directories above its target.
///
/// # Errors
///
/// A link that names nothing, a path that goes through one that names nothing,
/// a loop of more than [`MAX_LINKS`] links, and any `io` error reading a link
/// or a directory. None of them is a verdict.
fn walk_links(path: &Path) -> io::Result<Walk> {
    use std::os::unix::fs::MetadataExt;
    let absolute = std::path::absolute(path)?;
    let mut found = Walk::default();
    let mut resolved = PathBuf::from("/");
    found.enter(&resolved)?;
    let mut pending: VecDeque<Step> = steps(&absolute, false).into();
    let mut hops = 0;
    while let Some(step) = pending.pop_front() {
        let (name, from_link) = match step {
            Step::Root => {
                resolved = PathBuf::from("/");
                continue;
            }
            Step::Parent => {
                resolved.pop();
                continue;
            }
            Step::Name { name, from_link } => (name, from_link),
        };
        let candidate = resolved.join(&name);
        let meta = match std::fs::symlink_metadata(&candidate) {
            Ok(meta) => meta,
            Err(err) => {
                let linked = !found.links.is_empty();
                return Err(missing_name(path, &candidate, from_link, linked, err));
            }
        };
        if meta.file_type().is_symlink() {
            hops += 1;
            if hops > MAX_LINKS {
                return Err(io::Error::other(format!(
                    "{} names a loop of symbolic links ({})",
                    path.display(),
                    io::Error::from_raw_os_error(libc::ELOOP)
                )));
            }
            found.links.push(Link {
                path: candidate.clone(),
                owner: meta.uid(),
            });
            // A relative target resolves from the directory the link is in, which
            // `resolved` still is; an absolute one starts again from the root.
            for step in steps(&std::fs::read_link(&candidate)?, true)
                .into_iter()
                .rev()
            {
                pending.push_front(step);
            }
        } else {
            if !pending.is_empty() {
                found.enter(&candidate)?;
            }
            resolved = candidate;
        }
    }
    Ok(found)
}

/// Whether a path exists, without following a final symlink (D6).
fn traditional_exists(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// Refuses a capability-free program another uid could replace (D6/B2).
///
/// `BLASTIT_EXEC` names the binary a *child* `execve`s for `--role=dbproxy`. If
/// that file — or any directory above it — can be written by a uid other than
/// root and init's own, then that uid decides what runs next: it could put a
/// program of its own there, and dbproxy holds the real credentials (§2.2).
/// `/tmp` is the obvious trap (mode `1777`), and the message says so.
///
/// # Errors
///
/// A sentence naming the file, what is wrong with it, and where such a binary
/// belongs. The facts come from [`facts_of`], so an unreadable path is an error
/// rather than an assumption.
pub fn plain_is_protected(path: &Path, init_uid: u32) -> Result<(), String> {
    let facts = facts_of(path).map_err(|err| {
        format!(
            "{EXEC}={}: cannot be inspected ({err}), so the boot cannot tell whether another \
             uid could replace it",
            path.display()
        )
    })?;
    protected(&facts, init_uid).map_err(|wrong| {
        format!(
            "{EXEC}={} could be replaced by another uid: {wrong}. Point it at a binary in a \
             directory only root or init's uid can write, owned by root or by init's uid and \
             not writable by anyone else",
            path.display()
        )
    })
}

/// Whether [`Facts`] describe a file no other uid can replace (D6/B2).
///
/// Pure, so every combination of owner, mode and link is a unit test. The owner
/// clause is one rule (`owner_refusal`) applied to the file and to every link
/// on the way: a link is held to exactly the rule its file is.
///
/// # Errors
///
/// What is wrong with it, in the words of the message [`plain_is_protected`]
/// builds.
pub fn protected(facts: &Facts, init_uid: u32) -> Result<(), String> {
    let mut wrong = Vec::new();
    if let Some(why) = owner_refusal(facts.owner, init_uid) {
        wrong.push(format!("it is {why}"));
    }
    for link in &facts.links {
        if let Some(why) = owner_refusal(link.owner, init_uid) {
            wrong.push(format!(
                "the symbolic link {} is {why}",
                link.path.display()
            ));
        }
    }
    if facts.writable_by_others {
        wrong.push("it is group- or other-writable".to_string());
    }
    if facts.directory_writable_by_others {
        wrong.push(
            "a directory above it, or above a symbolic link on the way to it, is group- or \
             other-writable (a temporary directory, or `/tmp`, is the usual one)"
                .to_string(),
        );
    }
    if wrong.is_empty() {
        return Ok(());
    }
    Err(wrong.join("; "))
}

/// Why `owner` may not own a file or a symbolic link: anything but root and
/// init's own uid (D6/B2). The single owner clause both [`protected`] paths use.
fn owner_refusal(owner: u32, init_uid: u32) -> Option<String> {
    (owner != 0 && owner != init_uid).then(|| {
        format!("owned by uid {owner}, and only root or init's uid ({init_uid}) may own it")
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::path::PathBuf;

    use super::{Facts, Link, protected};

    /// Facts for a file nobody else can replace, reached through no link: the
    /// baseline each case changes.
    fn clean(owner: u32) -> Facts {
        Facts {
            owner,
            writable_by_others: false,
            directory_writable_by_others: false,
            links: Vec::new(),
        }
    }

    /// A link owned by `owner`, at a path a refusal can name.
    fn link(owner: u32) -> Link {
        Link {
            path: PathBuf::from("/proj/app/dist"),
            owner,
        }
    }

    #[test]
    fn a_link_owned_by_root_or_init_is_admitted() {
        let facts = Facts {
            links: vec![link(0), link(1000)],
            ..clean(0)
        };
        protected(&facts, 1000).expect("a link root or init owns is admitted");
    }

    #[test]
    fn a_link_owned_by_another_uid_is_refused_by_the_rule_its_file_follows() {
        let facts = Facts {
            links: vec![link(65534)],
            ..clean(0)
        };
        let err = protected(&facts, 1000).expect_err("a foreign link");
        assert_eq!(
            err,
            "the symbolic link /proj/app/dist is owned by uid 65534, and only root or init's uid \
             (1000) may own it"
        );
    }

    #[test]
    fn a_file_owned_by_another_uid_is_refused_by_the_same_rule() {
        let err = protected(&clean(65534), 1000).expect_err("a foreign file");
        assert_eq!(
            err,
            "it is owned by uid 65534, and only root or init's uid (1000) may own it"
        );
    }

    #[test]
    fn a_writable_directory_above_a_link_is_named_as_a_link_case() {
        let facts = Facts {
            directory_writable_by_others: true,
            links: vec![link(0)],
            ..clean(0)
        };
        let err = protected(&facts, 1000).expect_err("a writable directory");
        assert!(err.contains("above a symbolic link"), "{err}");
    }
}
