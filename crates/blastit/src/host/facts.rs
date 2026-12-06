//! The facts about a path that the placement decision and the provenance
//! checks read: whether a file carries file capabilities, whether two paths
//! are one file, and whether another uid could replace a path (D6).

use std::collections::VecDeque;
use std::ffi::OsString;
use std::io;
use std::path::{Component, Path, PathBuf};

use blastit_sys::pin::{PinnedKind, owner_refusal};
use blastit_sys::xattr::value_len_path;

use super::EXEC;

/// The extended attribute that holds a file's capabilities.
const CAPS_ATTR: &str = "security.capability";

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
/// Whatever [`blastit_sys::xattr::value_len_path`] cannot answer: `EACCES` on a
/// file we may not reach, `ENOENT` on one that is not there. "No such attribute"
/// and "no attributes on this filesystem" are answers (`false`), and an error is
/// never read as "no capabilities".
pub fn has_file_caps(path: &Path) -> io::Result<bool> {
    let len = value_len_path(path, CAPS_ATTR)
        .map_err(|err| io::Error::new(err.kind(), format!("{}: {err}", path.to_string_lossy())))?;
    // An empty `security.capability` value grants nothing, so it is not a capability.
    Ok(len.is_some_and(|len| len > 0))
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
/// (D6/B2): the owner and mode of the file it names, every real folder on the
/// way to it, and every symbolic link met on the way (#404, #478).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facts {
    /// The file the path names, every link followed: the real path a refusal
    /// names when the file itself is refused.
    pub file: PathBuf,
    /// What that file is: a [`PinnedKind::Folder`] when the path names a folder
    /// (a tree), a [`PinnedKind::File`] otherwise.
    pub file_kind: PinnedKind,
    /// The uid that owns the file the path names, with every link followed.
    pub owner: u32,
    /// Whether that file is group- or other-writable.
    pub writable_by_others: bool,
    /// Whether a uid other than root could write it through a bit root's group
    /// does not grant: the other-write bit, or a group-write bit on a group other
    /// than root's (gid 0). A claim that admits a root-group write (the `node`
    /// binary, `ADR-0018` §4) is judged by this instead of [`Self::writable_by_others`].
    pub writable_beyond_root_group: bool,
    /// Every real folder the path is reached through, each with its owner and
    /// whether its mode lets another uid write it (#478): the folders above the
    /// path as written and the real folders above the file it names, which a
    /// link can lead through.
    pub directories: Vec<Folder>,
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

/// A real folder met on the way to a path (#478).
///
/// Its owner is judged by the same rule as a file's and a link's: a folder that
/// another uid owns can be renamed, emptied or replaced by that uid at any mode.
/// Its mode is judged too, and a folder whose group or other bit lets another
/// uid write it is named by its own path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Folder {
    /// The folder by its real path, every link above it resolved.
    pub path: PathBuf,
    /// The uid that owns the folder.
    pub owner: u32,
    /// Whether the folder is group- or other-writable.
    pub writable_by_others: bool,
}

/// Reads [`Facts`] for `path`, following every symbolic link on the way.
///
/// A path is judged the way the kernel resolves it: each link is judged by its
/// owner, and each real folder the walk goes through is judged by its owner and
/// its mode, so a folder above a link's target counts even when the path as
/// written never names it.
///
/// # Errors
///
/// [`std::io::Error`] when the file or one of its folders cannot be inspected,
/// which is a path that cannot be checked and therefore cannot be used. A path
/// that does not exist is `NotFound`, as [`std::fs::metadata`] reports it, and so
/// is a name missing below a link's real folder: the nearest folder that exists
/// is the one to judge. A link that names nothing, or a loop of links, is an
/// error that is not `NotFound`, never a verdict.
pub fn facts_of(path: &Path) -> io::Result<Facts> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let found = walk_links(path)?;
    let metadata = std::fs::metadata(path)?;
    let mode = metadata.permissions().mode();
    // `S_IWGRP | S_IWOTH`: anybody but the owner may write it, so anybody but
    // the owner may replace the binary the children `execve`.
    let writable_by_others = mode & (0o020 | 0o002) != 0;
    // The `node` binary's mode rule, asked rather than restated (`ADR-0018` §4).
    let writable_beyond_root_group =
        blastit_sys::node_binary::binary_write_refusal(path, mode, metadata.gid(), metadata.uid())
            .is_some();
    Ok(Facts {
        file: found.file,
        file_kind: if metadata.is_dir() {
            PinnedKind::Folder
        } else {
            PinnedKind::File
        },
        owner: metadata.uid(),
        writable_by_others,
        writable_beyond_root_group,
        directories: found.directories,
        links: found.links,
    })
}

/// What one walk of a path met (#404, #478).
#[derive(Default)]
struct Walk {
    /// The real path the walk ended at: the file the path names.
    file: PathBuf,
    /// Every symbolic link on the way, in the order they were met.
    links: Vec<Link>,
    /// Every real folder the walk entered, once each, in the order it met them.
    directories: Vec<Folder>,
}

impl Walk {
    /// Judges a real folder the walk goes through: its owner and its mode (#478).
    fn enter(&mut self, directory: &Path) -> io::Result<()> {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if self
            .directories
            .iter()
            .any(|folder| folder.path == directory)
        {
            return Ok(());
        }
        let metadata = std::fs::metadata(directory)?;
        self.directories.push(Folder {
            path: directory.to_path_buf(),
            owner: metadata.uid(),
            writable_by_others: metadata.permissions().mode() & (0o020 | 0o002) != 0,
        });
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
/// written, once the link resolved to an existing folder, is `NotFound`: the
/// folder is not there *yet*, and the caller judges the nearest one that is,
/// which re-walks the link (`host::provenance`). A name missing from a link's own
/// target is a dangling link: it names nothing, which is an error and never a
/// verdict.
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
/// included), and the owner and mode of every real folder it enters. The
/// folders above the path as written are entered on the way, and so are the
/// real folders above a link's target.
///
/// # Errors
///
/// A link that names nothing, a path that goes through one that names nothing,
/// a loop of more than [`MAX_LINKS`] links, and any `io` error reading a link
/// or a folder. None of them is a verdict.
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
            // A relative target resolves from the folder the link is in, which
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
    found.file = resolved;
    Ok(found)
}

/// Refuses a capability-free program another uid could replace (D6/B2).
///
/// `BLASTIT_EXEC` names the binary a *child* `execve`s for `--role=dbproxy`. If
/// that file — or any folder above it — can be written by a uid other than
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
            "{EXEC}={} could be replaced by another uid: {wrong} Point it at a binary in a \
             directory only root or init's uid can write, owned by root or by init's uid and \
             not writable by anyone else.",
            path.display()
        )
    })
}

/// Whether [`Facts`] describe a file no other uid can replace (D6/B2).
///
/// Pure, so every combination of owner, mode and link is a unit test. Every
/// clause names its path and gives its fix as its own sentence. The owner clause
/// is one rule (`owner_refusal`, shared with every pinned-path check) applied to
/// the file, to every link on the way and to every folder on the way (#478): each
/// is held to exactly the rule its file is.
///
/// # Errors
///
/// What is wrong with it, one sentence per clause, joined with a space, in the
/// words of the message [`plain_is_protected`] builds.
pub fn protected(facts: &Facts, init_uid: u32) -> Result<(), String> {
    let mut wrong = Vec::new();
    wrong.extend(owner_refusal(
        &facts.file,
        facts.file_kind,
        facts.owner,
        init_uid,
    ));
    for link in &facts.links {
        wrong.extend(owner_refusal(
            &link.path,
            PinnedKind::Link,
            link.owner,
            init_uid,
        ));
    }
    // The file's own folder, when the path names a folder, is judged once, below
    // as the file itself.
    let folders = facts.directories.iter().filter(|f| f.path != facts.file);
    for folder in folders.clone() {
        wrong.extend(owner_refusal(
            &folder.path,
            PinnedKind::Folder,
            folder.owner,
            init_uid,
        ));
    }
    if facts.writable_by_others {
        let file = facts.file.display();
        wrong.push(format!(
            "{file} is group- or other-writable. Fix: chmod go-w {file}."
        ));
    }
    for folder in folders.filter(|f| f.writable_by_others) {
        let path = folder.path.display();
        wrong.push(format!(
            "{path} is group- or other-writable (a temporary folder such as /tmp is the usual \
             one). Fix: chmod go-w {path}."
        ));
    }
    if wrong.is_empty() {
        return Ok(());
    }
    Err(wrong.join(" "))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::path::PathBuf;

    use blastit_sys::pin::PinnedKind;

    use super::{Facts, Folder, Link, protected};

    /// Facts for a file nobody else can replace, reached through no link and no
    /// foreign folder: the baseline each case changes.
    fn clean(owner: u32) -> Facts {
        Facts {
            file: PathBuf::from("/proj/app/index.php"),
            file_kind: PinnedKind::File,
            owner,
            writable_by_others: false,
            writable_beyond_root_group: false,
            directories: Vec::new(),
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

    /// A real folder owned by `owner`, with the mode bit `writable`.
    fn folder(path: &str, owner: u32, writable: bool) -> Folder {
        Folder {
            path: PathBuf::from(path),
            owner,
            writable_by_others: writable,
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
            "/proj/app/dist is a symbolic link owned by uid 65534; only root or init's uid (1000) \
             may own it. Fix: chown -h root /proj/app/dist."
        );
    }

    #[test]
    fn a_file_owned_by_another_uid_is_refused_by_the_same_rule() {
        let err = protected(&clean(65534), 1000).expect_err("a foreign file");
        assert_eq!(
            err,
            "/proj/app/index.php is a file owned by uid 65534; only root or init's uid (1000) may \
             own it. Fix: chown root /proj/app/index.php."
        );
    }

    #[test]
    fn a_folder_owned_by_another_uid_is_refused_by_name_even_at_mode_0755() {
        // The folder's mode is not in the facts at all: `0755` reads as no writable
        // bit, so only its owner is what refuses it.
        let facts = Facts {
            directories: vec![folder("/srv/app/open", 1001, false)],
            ..clean(0)
        };
        let err = protected(&facts, 1000).expect_err("a foreign folder");
        assert_eq!(
            err,
            "/srv/app/open is a folder owned by uid 1001; only root or init's uid (1000) may own \
             it. Fix: chown root /srv/app/open."
        );
    }

    #[test]
    fn folders_owned_by_root_or_init_are_admitted() {
        let facts = Facts {
            directories: vec![
                folder("/srv", 0, false),
                folder("/srv/app/open", 1000, false),
            ],
            ..clean(1000)
        };
        protected(&facts, 1000).expect("folders root or init owns are admitted");
    }

    #[test]
    fn a_group_writable_folder_is_refused_naming_it_whoever_its_group_is() {
        // The `node` file admits a root-group write (`writable_beyond_root_group`,
        // #476); a folder never does, so its own mode bit names it.
        let facts = Facts {
            directories: vec![folder("/srv/app/open", 0, true)],
            ..clean(0)
        };
        let err = protected(&facts, 0).expect_err("a group-writable folder is refused");
        assert_eq!(
            err,
            "/srv/app/open is group- or other-writable (a temporary folder such as /tmp is the \
             usual one). Fix: chmod go-w /srv/app/open."
        );
    }

    #[test]
    fn a_group_writable_file_is_named_with_its_chmod_fix() {
        let facts = Facts {
            writable_by_others: true,
            ..clean(0)
        };
        let err = protected(&facts, 0).expect_err("a writable file");
        assert_eq!(
            err,
            "/proj/app/index.php is group- or other-writable. Fix: chmod go-w /proj/app/index.php."
        );
    }

    #[test]
    fn a_writable_folder_above_a_link_is_named_as_the_folder_that_is_writable() {
        let facts = Facts {
            directories: vec![folder("/proj/app/open", 0, true)],
            links: vec![link(0)],
            ..clean(0)
        };
        let err = protected(&facts, 1000).expect_err("a writable folder");
        assert!(
            err.contains(
                "/proj/app/open is group- or other-writable (a temporary folder such as /tmp is \
                 the usual one). Fix: chmod go-w /proj/app/open."
            ),
            "{err}"
        );
    }
}
