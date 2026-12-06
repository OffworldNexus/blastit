//! The four pinned objects a Node view runs from, and the bootstrap this crate
//! writes for it (ADR-0018 points 1 and 4).
//!
//! `node` is held open as a descriptor and started with `execveat(fd, "",
//! AT_EMPTY_PATH)`, so the inode that was admitted is the one that runs and no path
//! is resolved again. The shim, the bootstrap and the
//! entry are loaded by path, so they are pinned by identity and re-checked
//! before the view is used: a replacement is [`NodeError::Replaced`], never a
//! silent reload.

use std::fs::{self, OpenOptions, Permissions};
use std::io::Write;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

use blastit_sys::child::Privileges;
use blastit_sys::pin::open_pinned;

use crate::error::NodeError;
use crate::pin::{Pin, WriteRule};

/// The bootstrap module, embedded here: `blastit-view-node` owns it, and it is
/// written `0444` into a `0555` directory at every spawn, never read from the
/// application's tree.
pub const BOOTSTRAP_SOURCE: &str = include_str!("../bootstrap/view.mjs");

/// The websocket facade the bootstrap imports beside itself (ADR-0018 point 8). It
/// is written and pinned with the bootstrap, in the same sealed directory.
pub const UPGRADE_SOURCE: &str = include_str!("../bootstrap/upgrade.mjs");

/// The per-flow CPU accounting the bootstrap imports beside itself (ADR-0018 point 7,
/// #220). It is written and pinned with the bootstrap, in the same sealed directory.
pub const ACCOUNTING_SOURCE: &str = include_str!("../bootstrap/accounting.mjs");

/// The lowest `node` major a view may run on (ADR-0018 point 4). The tested lines
/// are 22, 24 and 26; an older `node` is refused before a view is spawned.
pub const MIN_NODE_MAJOR: u32 = 22;

/// How a view's bootstrap runs the application (`ADR-0018` point 6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeMode {
    /// The entry is imported and served as it is: `blastit`, `blastit check`, and
    /// a `blastit dev` project without Vite.
    Serve,
    /// `blastit dev` on a project with Vite: the view runs Vite in middleware
    /// mode, every request passes through it first, and the entry is loaded
    /// through Vite's module graph. The entry is not pinned, because it is the
    /// file the developer edits.
    Vite,
}

impl NodeMode {
    /// The word the bootstrap's `--mode=` flag takes.
    #[must_use]
    pub const fn flag(self) -> &'static str {
        match self {
            Self::Serve => "serve",
            Self::Vite => "vite",
        }
    }
}

const BOOTSTRAP_DIR: &str = "bootstrap";
const BOOTSTRAP_FILE: &str = "view.mjs";
const UPGRADE_FILE: &str = "upgrade.mjs";
const ACCOUNTING_FILE: &str = "accounting.mjs";

/// The major of a `node --version` line (`v22.23.5` gives `22`), or `None` for
/// anything else.
#[must_use]
pub fn node_major(version: &str) -> Option<u32> {
    version
        .trim()
        .strip_prefix('v')?
        .split('.')
        .next()?
        .parse()
        .ok()
}

/// Who runs a Node view boot and who may own its files: the identity the owner rule
/// judges every pinned object against (`blastit_sys::pin`, #383 A).
///
/// The caller reads the boot's effective uid once, at its composition root, and passes
/// it in; the constructor never asks the process for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BootIdentity {
    /// The identity each view keeps: `DropTo(uid)` in production, `Shared` in `dev`.
    pub privileges: Privileges,
    /// This boot's effective uid: root and this uid are the only owners a pin admits.
    pub init_uid: u32,
}

/// The pinned objects of one Node view boot, and the bootstrap they lead to.
pub struct NodeRuntime {
    node: OwnedFd,
    node_pin: Pin,
    shim_pin: Pin,
    bootstrap_pin: Pin,
    upgrade_pin: Pin,
    accounting_pin: Pin,
    /// `None` in [`NodeMode::Vite`]: Vite loads the entry, and its edits are the
    /// developer's to make.
    entry_pin: Option<Pin>,
    entry: PathBuf,
    mode: NodeMode,
    privileges: Privileges,
    /// This boot's effective uid, read once when the runtime was prepared: the owner
    /// rule admits root and this uid, and no route's uid (`blastit_sys::pin`).
    init_uid: u32,
}

impl NodeRuntime {
    /// Pins `node`, the shim and (in [`NodeMode::Serve`]) the entry, writes the
    /// bootstrap into a new `scratch/bootstrap` directory, and pins that too.
    ///
    /// `scratch` must exist and must not already hold a `bootstrap` directory:
    /// each boot writes its own, so a replaced bootstrap cannot be mistaken for
    /// the one this boot wrote.
    ///
    /// # Errors
    ///
    /// [`NodeError::Refused`] for a path that is not absolute, an entry that is
    /// not a `.mjs`, `.js` or `.cjs` file or names a `..` component, or a file
    /// the ownership rule refuses. [`NodeError::Io`] for a filesystem failure.
    pub fn prepare(
        scratch: &Path,
        node: &Path,
        shim: &Path,
        entry: &Path,
        identity: BootIdentity,
    ) -> Result<Self, NodeError> {
        Self::prepare_in_mode(scratch, node, shim, entry, identity, NodeMode::Serve)
    }

    /// [`NodeRuntime::prepare`] for a boot that runs its views in `mode`: a
    /// `blastit dev` project with Vite prepares in [`NodeMode::Vite`], where the
    /// entry is not pinned.
    ///
    /// # Errors
    ///
    /// As [`NodeRuntime::prepare`].
    pub fn prepare_in_mode(
        scratch: &Path,
        node: &Path,
        shim: &Path,
        entry: &Path,
        identity: BootIdentity,
        mode: NodeMode,
    ) -> Result<Self, NodeError> {
        let BootIdentity {
            privileges,
            init_uid,
        } = identity;
        require_absolute("scratch", scratch)?;
        require_absolute("node", node)?;
        require_absolute("shim", shim)?;
        require_absolute("entry", entry)?;
        check_entry_name(entry)?;

        let node_pin = Pin::record("node", node, privileges, WriteRule::Binary, init_uid)?;
        let node_object =
            open_pinned(node, Some(node_pin.identity())).map_err(|err| NodeError::Refused {
                what: "node",
                path: node.to_path_buf(),
                reason: err.to_string(),
            })?;
        let shim_pin = Pin::record("shim", shim, privileges, WriteRule::GroupAndOther, init_uid)?;
        let entry_pin = match mode {
            NodeMode::Serve => Some(Pin::record(
                "entry",
                entry,
                privileges,
                WriteRule::GroupAndOther,
                init_uid,
            )?),
            NodeMode::Vite => None,
        };
        let (bootstrap, upgrade, accounting) = write_bootstrap(scratch)?;
        let bootstrap_pin = Pin::record(
            "bootstrap",
            &bootstrap,
            privileges,
            WriteRule::GroupAndOther,
            init_uid,
        )?;
        let upgrade_pin = Pin::record(
            "upgrade",
            &upgrade,
            privileges,
            WriteRule::GroupAndOther,
            init_uid,
        )?;
        let accounting_pin = Pin::record(
            "accounting",
            &accounting,
            privileges,
            WriteRule::GroupAndOther,
            init_uid,
        )?;
        Ok(Self {
            node: node_object,
            node_pin,
            shim_pin,
            bootstrap_pin,
            upgrade_pin,
            accounting_pin,
            entry_pin,
            entry: entry.to_path_buf(),
            mode,
            privileges,
            init_uid,
        })
    }

    /// Records the entry's identity again, for a `blastit dev` reload that restarts
    /// the views: the entry was edited on purpose, so the views that start next
    /// pin what is there now. The other pins are not re-recorded, and a production
    /// boot never calls this.
    ///
    /// # Errors
    ///
    /// The refusal the entry's identity check gives, as for the boot's own pin.
    pub fn repin_entry(&mut self) -> Result<(), NodeError> {
        if let Some(pin) = self.entry_pin.as_mut() {
            *pin = Pin::record(
                "entry",
                &self.entry,
                self.privileges,
                WriteRule::GroupAndOther,
                self.init_uid,
            )?;
        }
        Ok(())
    }

    /// Re-checks every pin. A view is never started, and never dispatched to,
    /// while one of its four objects has changed since boot.
    ///
    /// # Errors
    ///
    /// [`NodeError::Replaced`] for the first object that changed.
    pub fn verify_pins(&self) -> Result<(), NodeError> {
        self.node_pin.verify()?;
        self.shim_pin.verify()?;
        self.bootstrap_pin.verify()?;
        self.upgrade_pin.verify()?;
        self.accounting_pin.verify()?;
        match &self.entry_pin {
            Some(pin) => pin.verify(),
            None => Ok(()),
        }
    }

    /// The mode this boot was prepared in. A view forked from these objects runs
    /// the bootstrap in this mode, and [`crate::fork_node_view`] checks it.
    #[must_use]
    pub const fn mode(&self) -> NodeMode {
        self.mode
    }

    /// The absolute path of the bootstrap module this boot wrote.
    #[must_use]
    pub fn bootstrap_path(&self) -> &Path {
        self.bootstrap_pin.path()
    }

    /// The path of the napi-rs shim the bootstrap `require()`s.
    #[must_use]
    pub fn shim_path(&self) -> &Path {
        self.shim_pin.path()
    }

    /// The path of the application entry the bootstrap imports.
    #[must_use]
    pub fn entry_path(&self) -> &Path {
        &self.entry
    }

    /// The pinned `node` descriptor: the fork keeps it, and the exec runs it.
    pub(crate) fn node_fd(&self) -> BorrowedFd<'_> {
        self.node.as_fd()
    }
}

/// Writes `scratch/bootstrap/view.mjs`, `upgrade.mjs` and `accounting.mjs` as `0444`,
/// seals the directory `0555`, and returns the three paths.
#[expect(
    clippy::disallowed_methods,
    reason = "create_dir is the exclusive mkdir that refuses a reused scratch (AlreadyExists); the directory is sealed 0555 below, so the creation mode does not survive (ADR-0019)"
)]
fn write_bootstrap(scratch: &Path) -> Result<(PathBuf, PathBuf, PathBuf), NodeError> {
    let dir = scratch.join(BOOTSTRAP_DIR);
    let io_error = |what: &'static str, path: &Path| {
        let path = path.to_path_buf();
        move |source: std::io::Error| NodeError::Io { what, path, source }
    };
    fs::create_dir(&dir).map_err(|err| {
        if err.kind() == std::io::ErrorKind::AlreadyExists {
            NodeError::Refused {
                what: "bootstrap",
                path: dir.clone(),
                reason: "already exists; each boot needs a fresh scratch directory".to_owned(),
            }
        } else {
            NodeError::Io {
                what: "create",
                path: dir.clone(),
                source: err,
            }
        }
    })?;
    let file = dir.join(BOOTSTRAP_FILE);
    let upgrade = dir.join(UPGRADE_FILE);
    let accounting = dir.join(ACCOUNTING_FILE);
    write_readonly(&file, BOOTSTRAP_SOURCE)?;
    write_readonly(&upgrade, UPGRADE_SOURCE)?;
    write_readonly(&accounting, ACCOUNTING_SOURCE)?;
    fs::set_permissions(&dir, Permissions::from_mode(0o555)).map_err(io_error("chmod", &dir))?;
    Ok((file, upgrade, accounting))
}

/// Creates `path` as a new `0444` file holding `source`.
fn write_readonly(path: &Path, source: &str) -> Result<(), NodeError> {
    let mut handle = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o444)
        .open(path)
        .map_err(|source| NodeError::Io {
            what: "create",
            path: path.to_path_buf(),
            source,
        })?;
    handle
        .write_all(source.as_bytes())
        .map_err(|source| NodeError::Io {
            what: "write",
            path: path.to_path_buf(),
            source,
        })?;
    drop(handle);
    fs::set_permissions(path, Permissions::from_mode(0o444)).map_err(|source| NodeError::Io {
        what: "chmod",
        path: path.to_path_buf(),
        source,
    })
}

fn require_absolute(what: &'static str, path: &Path) -> Result<(), NodeError> {
    if path.is_absolute() {
        Ok(())
    } else {
        Err(NodeError::Refused {
            what,
            path: path.to_path_buf(),
            reason: "must be an absolute path".to_owned(),
        })
    }
}

/// The entry is a module the bootstrap imports: a `.mjs`, `.js` or `.cjs` file,
/// named without a `..` step.
fn check_entry_name(entry: &Path) -> Result<(), NodeError> {
    let refuse = |reason: &str| NodeError::Refused {
        what: "entry",
        path: entry.to_path_buf(),
        reason: reason.to_owned(),
    };
    if entry.components().any(|part| part == Component::ParentDir) {
        return Err(refuse(
            "names a `..` step; name the file inside the project",
        ));
    }
    match entry.extension().and_then(|ext| ext.to_str()) {
        Some("mjs" | "js" | "cjs") => Ok(()),
        _ => Err(refuse("must end in .mjs, .js or .cjs")),
    }
}
