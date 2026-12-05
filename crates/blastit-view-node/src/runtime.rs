//! The four pinned objects a Node view runs from, and the bootstrap this crate
//! writes for it (ADR-0018 points 1 and 4).
//!
//! `node` is held open as a descriptor and exec'd by `/proc/self/fd/<n>`, so the
//! inode that was admitted is the one that runs. The shim, the bootstrap and the
//! entry are loaded by path, so they are pinned by identity and re-checked
//! before the view is used: a replacement is [`NodeError::Replaced`], never a
//! silent reload.

use std::fs::{self, OpenOptions, Permissions};
use std::io::Write;
use std::os::fd::RawFd;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

use blastit_sys::child::Privileges;
use blastit_sys::pin::SharedObject;

use crate::error::NodeError;
use crate::pin::Pin;

/// The bootstrap module, embedded here: `blastit-view-node` owns it, and it is
/// written `0444` into a `0555` directory at every spawn, never read from the
/// application's tree.
pub const BOOTSTRAP_SOURCE: &str = include_str!("../bootstrap/view.mjs");

/// The lowest `node` major a view may run on (ADR-0018 point 4). The tested lines
/// are 22, 24 and 26; an older `node` is refused before a view is spawned.
pub const MIN_NODE_MAJOR: u32 = 22;

const BOOTSTRAP_DIR: &str = "bootstrap";
const BOOTSTRAP_FILE: &str = "view.mjs";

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

/// The pinned objects of one Node view boot, and the bootstrap they lead to.
pub struct NodeRuntime {
    node: SharedObject,
    node_pin: Pin,
    shim_pin: Pin,
    bootstrap_pin: Pin,
    entry_pin: Pin,
}

impl NodeRuntime {
    /// Pins `node`, the shim and the entry, writes the bootstrap into a new
    /// `scratch/bootstrap` directory, and pins that too.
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
        privileges: Privileges,
    ) -> Result<Self, NodeError> {
        require_absolute("scratch", scratch)?;
        require_absolute("node", node)?;
        require_absolute("shim", shim)?;
        require_absolute("entry", entry)?;
        check_entry_name(entry)?;

        let node_pin = Pin::record("node", node, privileges)?;
        let node_object = SharedObject::open(node, Some(node_pin.identity())).map_err(|err| {
            NodeError::Refused {
                what: "node",
                path: node.to_path_buf(),
                reason: err.to_string(),
            }
        })?;
        let shim_pin = Pin::record("shim", shim, privileges)?;
        let entry_pin = Pin::record("entry", entry, privileges)?;
        let bootstrap = write_bootstrap(scratch)?;
        let bootstrap_pin = Pin::record("bootstrap", &bootstrap, privileges)?;
        Ok(Self {
            node: node_object,
            node_pin,
            shim_pin,
            bootstrap_pin,
            entry_pin,
        })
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
        self.entry_pin.verify()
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
        self.entry_pin.path()
    }

    /// The `node` descriptor the fork keeps, so the exec can name it.
    pub(crate) fn node_fd(&self) -> RawFd {
        self.node.as_raw_fd()
    }

    /// `/proc/self/fd/<n>`: the spelling `execve` takes to run the pinned inode.
    pub(crate) fn node_exec_path(&self) -> PathBuf {
        self.node.path()
    }
}

/// Writes `scratch/bootstrap/view.mjs` as `0444` and seals the directory `0555`.
fn write_bootstrap(scratch: &Path) -> Result<PathBuf, NodeError> {
    let dir = scratch.join(BOOTSTRAP_DIR);
    let file = dir.join(BOOTSTRAP_FILE);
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
    let mut handle = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o444)
        .open(&file)
        .map_err(io_error("create", &file))?;
    handle
        .write_all(BOOTSTRAP_SOURCE.as_bytes())
        .map_err(io_error("write", &file))?;
    drop(handle);
    fs::set_permissions(&file, Permissions::from_mode(0o444)).map_err(io_error("chmod", &file))?;
    fs::set_permissions(&dir, Permissions::from_mode(0o555)).map_err(io_error("chmod", &dir))?;
    Ok(file)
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
