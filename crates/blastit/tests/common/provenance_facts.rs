//! The constructed-facts helpers the three `critical_provenance_*` suites share.
//!
//! Every verdict those suites judge is decided on [`Facts`] written field by field
//! and handed to `protected`, so each owner and mode is a literal and no verdict
//! depends on the host, the uid the suite runs as, or `$XDG_RUNTIME_DIR`. The
//! walk's own entries (the real folders and links `facts_of` returns) are looked
//! up by path with [`folder_at`] and [`link_at`]. A suite includes this module
//! with `#[path]`, so each binary compiles every helper and [`allow`] covers the
//! ones it does not call.
//!
//! The only thing taken from the host is [`seed`]: the kernel's `/proc/self`.

#![allow(dead_code)]

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use blastit::host::{Facts, facts_of};
use blastit_sys::pin::PinnedKind;
use blastit_testkit::scratch::Scratch;

/// The init uid every constructed verdict is decided for. Owners are literals.
pub const INIT: u32 = 1000;
/// Another uid: the owner every refusal names.
pub const OTHER: u32 = 1001;

/// The uid this process runs as: the owner of every real fixture the walk cases
/// make, which their `facts_of` assertions compare against.
pub fn euid() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// The kernel's own `/proc/self`, a symbolic link on every Linux host. Its `Folder`
/// and `Link` values are the only thing taken from the host: their types are not
/// nameable outside the crate, so [`constructed`] copies one of each and overwrites
/// every field it judges.
fn seed() -> Facts {
    facts_of(Path::new("/proc/self")).expect("the kernel answers for /proc/self")
}

/// Facts a case writes field by field: `file` owned by `owner`, reached through the
/// folders `folders` (path, owner, whether another uid can write it) and the links
/// `links` (path, owner). The file is a file nobody else can write; a case sets
/// `file_kind` when the file is a folder.
pub fn constructed(
    file: &str,
    owner: u32,
    folders: &[(&str, u32, bool)],
    links: &[(&str, u32)],
) -> Facts {
    let template = seed();
    let directories = folders
        .iter()
        .map(|&(path, uid, writable)| {
            let mut folder = template.directories[0].clone();
            folder.path = path.into();
            folder.owner = uid;
            folder.writable_by_others = writable;
            folder
        })
        .collect();
    let link_entries = links
        .iter()
        .map(|&(path, uid)| {
            let mut link = template.links[0].clone();
            link.path = path.into();
            link.owner = uid;
            link
        })
        .collect();
    Facts {
        file: file.into(),
        file_kind: PinnedKind::File,
        owner,
        writable_by_others: false,
        writable_beyond_root_group: false,
        directories,
        links: link_entries,
    }
}

/// What `facts_of` judged for the folder at `path`: its owner and whether another
/// uid can write it. Looked up by path, never by position.
pub fn folder_at(facts: &Facts, path: &Path) -> (u32, bool) {
    facts
        .directories
        .iter()
        .find(|folder| folder.path.as_path() == path)
        .map(|folder| (folder.owner, folder.writable_by_others))
        .unwrap_or_else(|| panic!("facts_of did not judge the folder {}", path.display()))
}

/// What `facts_of` judged for the link at `path`: its owner.
pub fn link_at(facts: &Facts, path: &Path) -> u32 {
    facts
        .links
        .iter()
        .find(|link| link.path.as_path() == path)
        .map(|link| link.owner)
        .unwrap_or_else(|| panic!("facts_of did not judge the link {}", path.display()))
}

/// The refusal for a folder another uid owns, at `path`, with its `chown`.
pub fn folder_owned(path: &str, owner: u32) -> String {
    format!(
        "{path} is a folder owned by uid {owner}; only root or init's uid ({INIT}) may own it. \
         Fix: chown root {path}."
    )
}

/// The refusal for a file another uid owns, at `path`, with its `chown`.
pub fn file_owned(path: &str, owner: u32) -> String {
    format!(
        "{path} is a file owned by uid {owner}; only root or init's uid ({INIT}) may own it. Fix: \
         chown root {path}."
    )
}

/// The refusal for a link another uid owns, at `path`, with its `chown -h`.
pub fn link_owned(path: &str, owner: u32) -> String {
    format!(
        "{path} is a symbolic link owned by uid {owner}; only root or init's uid ({INIT}) may own \
         it. Fix: chown -h root {path}."
    )
}

/// The refusal for a folder another uid can write, at `path`.
pub fn writable_folder(path: &str) -> String {
    format!(
        "{path} is group- or other-writable (a temporary folder such as /tmp is the usual one). \
         Fix: chmod go-w {path}."
    )
}

/// A private scratch tree under `CARGO_TARGET_TMPDIR`, named by its canonical path so
/// every entry `facts_of` returns is the real path the case built. Removed when the
/// case passes and kept for evidence when it fails (ADR-0019).
pub struct Tree {
    pub root: PathBuf,
    _scratch: Scratch,
}

impl Tree {
    /// A tree in a scratch under `CARGO_TARGET_TMPDIR`, named `<family>-<pid>-<tag>`.
    pub fn new(family: &str, tag: &str) -> Self {
        Self::under(Path::new(env!("CARGO_TARGET_TMPDIR")), family, tag)
    }

    /// A tree in a scratch under `base`, for a suite whose fixture must sit under
    /// a folder no other uid can write (a root-owned deployment folder).
    pub fn under(base: &Path, family: &str, tag: &str) -> Self {
        let scratch = Scratch::private(base, family, tag);
        let root = fs::canonicalize(scratch.path()).expect("the scratch tree");
        Self {
            root,
            _scratch: scratch,
        }
    }

    /// The absolute path of `relative` under the tree.
    pub fn at(&self, relative: &str) -> PathBuf {
        self.root.join(relative)
    }

    /// A directory with exactly `mode` (the umask does not apply to `chmod`).
    pub fn dir(&self, relative: &str, mode: u32) -> PathBuf {
        let path = self.at(relative);
        blastit_testkit::fs::create_dirs(&path).expect("a fixture directory");
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).expect("a fixture mode");
        path
    }

    /// A file with `contents` and exactly `mode`; its parent exists already.
    pub fn file(&self, relative: &str, contents: &str, mode: u32) -> PathBuf {
        let path = self.at(relative);
        fs::write(&path, contents).expect("a fixture file");
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).expect("a fixture mode");
        path
    }

    /// A symbolic link at `relative` naming `target`, which need not exist.
    pub fn link(&self, target: &Path, relative: &str) -> PathBuf {
        let path = self.at(relative);
        symlink(target, &path).expect("a fixture link");
        path
    }
}
