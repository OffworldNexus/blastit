//! The pinned objects a Node view runs from (ADR-0018 points 1 and 4).
//!
//! `node` is held open as a descriptor and started with `execveat(fd, "", AT_EMPTY_PATH)`,
//! so the inode that was admitted is the one that runs and no path is resolved again.
//! The bootstrap is one module, composed and sealed in a `memfd` ([`crate::bootstrap`]),
//! and `node` runs it from `/proc/self/fd/<n>`. The napi shim is copied, at boot, from the
//! descriptor the boot verified into a sealed `memfd` ([`Pin::sealed_copy`]), and `node`
//! loads it from that copy. Neither has a name or a directory a swap could reach. The
//! entry is loaded by name, because it is the application's own tree; it is pinned by
//! identity and the owner rule ([`crate::pin`]).

use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::path::{Component, Path, PathBuf};

use blastit_sys::child::Privileges;
use blastit_sys::pin::open_pinned;

use crate::bootstrap;
use crate::error::NodeError;
use crate::pin::{Pin, WriteRule};
use crate::surface::Surface;

/// The lowest `node` major a view may run on (ADR-0018 point 4). The tested lines
/// are 22, 24 and 26; an older `node` is refused before a view is spawned.
pub const MIN_NODE_MAJOR: u32 = 22;

/// What the bootstrap's refusal names: it is not a file, so it has no path.
const SEALED: &str = "(sealed in memory)";

/// The name the sealed shim copy is labelled with (`/proc/self/fd` shows it).
const SHIM_MEMFD_NAME: &str = "blastit-napi-shim";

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

/// Which Vite form a `blastit dev` boot runs, as stage 0 decided it (`ADR-0018` point 6).
/// The bootstrap is told by a flag, never the environment, and words its boot line by it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViteBoot<'a> {
    /// A view with no entry, and Vite installed where the search finds it (`#520`, `#578`).
    Shortcut {
        /// The folder whose `node_modules/vite` Vite is imported from, absolute.
        install: &'a Path,
    },
    /// The Blastfile's `entrypoint vite` (`#543`).
    Declared {
        /// The config it names, or `None` for Vite's own lookup in the working directory.
        config: Option<&'a Path>,
        /// The folder whose `node_modules/vite` Vite is imported from, absolute (`#578`).
        install: &'a Path,
    },
}

impl ViteBoot<'_> {
    /// The install folder this form runs Vite from.
    #[must_use]
    fn install(&self) -> &Path {
        match self {
            Self::Shortcut { install } | Self::Declared { install, .. } => install,
        }
    }
}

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
    /// The napi-rs shim: a sealed copy of the file the boot verified, which `node` loads.
    shim: OwnedFd,
    /// The shim's record, judged by name before every fork (a replaced file is named).
    shim_pin: Pin,
    /// The sealed bootstrap module: `node` runs it from its descriptor.
    bootstrap: OwnedFd,
    /// `None` in [`NodeMode::Vite`]: Vite loads the entry, and its edits are the
    /// developer's to make.
    entry_pin: Option<Pin>,
    /// `None` for a Vite boot with no entry file (`prepare_vite`).
    entry: Option<PathBuf>,
    mode: NodeMode,
    /// The Vite config file a `blastit dev` Vite boot loads (`#543`, `entrypoint vite
    /// "<config>"`), absolute and already judged by stage 0. `None` is Vite's own lookup in
    /// the working directory.
    vite_config: Option<PathBuf>,
    /// Whether the Vite boot is the `entrypoint vite` form ([`ViteBoot::Declared`]), not the
    /// entry-less shortcut.
    vite_declared: bool,
    /// The folder whose `node_modules/vite` a Vite boot imports Vite from (`#578`), absolute and
    /// judged by stage 0 and stage 1's search. `None` for a served boot.
    vite_install: Option<PathBuf>,
    privileges: Privileges,
    /// This boot's effective uid, read once when the runtime was prepared: the owner
    /// rule admits root and this uid, and no route's uid (`blastit_sys::pin`).
    init_uid: u32,
    /// The surface the bootstrap is told it runs on (`--surface=`). [`Surface::Production`]
    /// until the composition root sets it ([`NodeRuntime::with_surface`]).
    surface: Surface,
}

/// The entry's identity as a save records it, before the save is known to load (#643).
///
/// [`NodeRuntime::record_entry`] makes it and [`NodeRuntime::commit_entry`] takes it into
/// the boot's pin. A refused save drops it, and the views keep the pin they had.
pub struct EntryRecord {
    pin: Option<Pin>,
}

impl NodeRuntime {
    /// Pins `node`, the shim and the entry, copies the shim into a sealed memory file from
    /// its verified descriptor, and seals the bootstrap in memory.
    ///
    /// # Errors
    ///
    /// [`NodeError::Refused`] for a path that is not absolute, an entry that is not a
    /// `.mjs`, `.js` or `.cjs` file or names a `..` component, or a file the ownership
    /// rule refuses. [`NodeError::Io`] for a filesystem failure.
    pub fn prepare(
        node: &Path,
        shim: &Path,
        entry: &Path,
        identity: BootIdentity,
    ) -> Result<Self, NodeError> {
        Self::prepare_objects(node, shim, Some(entry), identity, None)
    }

    /// [`NodeRuntime::prepare`] for a boot that runs its views under Vite when `vite` is
    /// `Some` (`blastit dev`, a project with Vite): the boot is then [`NodeMode::Vite`], the
    /// entry is not pinned, because Vite loads it, and `vite` names the form and the install
    /// folder Vite runs from. `None` is a served boot, [`NodeMode::Serve`].
    ///
    /// # Errors
    ///
    /// As [`NodeRuntime::prepare`], and a Vite install folder that is not absolute.
    pub fn prepare_in_mode(
        node: &Path,
        shim: &Path,
        entry: &Path,
        identity: BootIdentity,
        vite: Option<ViteBoot<'_>>,
    ) -> Result<Self, NodeError> {
        Self::prepare_objects(node, shim, Some(entry), identity, vite)
    }

    /// The boot a Vite view with no entry file gets in `blastit dev` (`ADR-0018` point 6): Vite
    /// runs in the working directory. `form` says which one: [`ViteBoot::Shortcut`] (`#520`), or
    /// [`ViteBoot::Declared`] for `entrypoint vite` (`#543`), whose config is absolute and already
    /// judged by stage 0 (inside the Blastfile's folder), or Vite's own lookup when none is named.
    ///
    /// # Errors
    ///
    /// As [`NodeRuntime::prepare`], without the entry's checks, and a declared `config` that is
    /// not an absolute path.
    pub fn prepare_vite(
        node: &Path,
        shim: &Path,
        identity: BootIdentity,
        form: ViteBoot<'_>,
    ) -> Result<Self, NodeError> {
        Self::prepare_objects(node, shim, None, identity, Some(form))
    }

    fn prepare_objects(
        node: &Path,
        shim: &Path,
        entry: Option<&Path>,
        identity: BootIdentity,
        vite: Option<ViteBoot<'_>>,
    ) -> Result<Self, NodeError> {
        let BootIdentity {
            privileges,
            init_uid,
        } = identity;
        let mode = if vite.is_some() {
            NodeMode::Vite
        } else {
            NodeMode::Serve
        };
        let (vite_config, vite_declared) = match vite {
            Some(ViteBoot::Declared { config, .. }) => (config, true),
            _ => (None, false),
        };
        let vite_install = vite.map(|form| form.install().to_path_buf());
        require_absolute("node", node)?;
        require_absolute("shim", shim)?;
        if let Some(config) = vite_config {
            require_absolute("vite config", config)?;
        }
        if let Some(install) = &vite_install {
            require_absolute("vite install", install)?;
        }
        match entry {
            Some(entry) => {
                require_absolute("entry", entry)?;
                check_entry_name(entry)?;
            }
            None if mode == NodeMode::Serve => {
                return Err(NodeError::Refused {
                    what: "entry",
                    path: PathBuf::new(),
                    reason: "a served view names no entry".to_owned(),
                });
            }
            None => {}
        }

        let node_pin = Pin::record("node", node, privileges, WriteRule::Binary, init_uid)?;
        let node_object =
            open_pinned(node, Some(node_pin.identity())).map_err(|err| NodeError::Refused {
                what: "node",
                path: node.to_path_buf(),
                reason: err.to_string(),
            })?;
        let shim_pin = Pin::record("shim", shim, privileges, WriteRule::GroupAndOther, init_uid)?;
        let shim_object = shim_pin.sealed_copy(SHIM_MEMFD_NAME)?;
        let entry_pin = match (mode, entry) {
            (NodeMode::Serve, Some(entry)) => Some(Pin::record(
                "entry",
                entry,
                privileges,
                WriteRule::GroupAndOther,
                init_uid,
            )?),
            _ => None,
        };
        let source = bootstrap::compose().map_err(|reason| NodeError::Refused {
            what: "bootstrap",
            path: PathBuf::from(SEALED),
            reason,
        })?;
        let bootstrap = bootstrap::seal(&source).map_err(|source| NodeError::Io {
            what: "bootstrap",
            path: PathBuf::from(SEALED),
            source,
        })?;
        Ok(Self {
            node: node_object,
            node_pin,
            shim: shim_object,
            shim_pin,
            bootstrap,
            entry_pin,
            entry: entry.map(Path::to_path_buf),
            mode,
            vite_config: vite_config.map(Path::to_path_buf),
            vite_declared,
            vite_install,
            privileges,
            init_uid,
            surface: Surface::Production,
        })
    }

    /// Sets the surface this boot runs on. The composition root decides it: `blastit dev`
    /// is [`Surface::Dev`], and every other boot keeps the production default this
    /// constructor starts from, so a call that is missed fails closed.
    #[must_use]
    pub fn with_surface(mut self, surface: Surface) -> Self {
        self.surface = surface;
        self
    }

    /// The surface this boot runs on.
    #[must_use]
    pub const fn surface(&self) -> Surface {
        self.surface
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
        let record = self.record_entry()?;
        self.commit_entry(record);
        Ok(())
    }

    /// Records the entry's identity now, without changing the pin the views run from. A
    /// save's check (#643) takes this before its probe loads the entry, so the identity
    /// the views are later pinned to is the one the probe read.
    ///
    /// # Errors
    ///
    /// The refusal the entry's identity check gives, as for the boot's own pin.
    pub fn record_entry(&self) -> Result<EntryRecord, NodeError> {
        let pin = match (self.entry_pin.is_some(), self.entry.as_deref()) {
            (true, Some(entry)) => Some(Pin::record(
                "entry",
                entry,
                self.privileges,
                WriteRule::GroupAndOther,
                self.init_uid,
            )?),
            _ => None,
        };
        Ok(EntryRecord { pin })
    }

    /// Makes a recorded entry the pin the views run from. Only a save that loads is
    /// committed: a refused save drops its record, and the previous pin stays.
    pub fn commit_entry(&mut self, record: EntryRecord) {
        if let (Some(slot), Some(pin)) = (self.entry_pin.as_mut(), record.pin) {
            *slot = pin;
        }
    }

    /// Re-checks every pin the boot holds by name: `node`, the shim and the entry. A view
    /// is never started, and never dispatched to, while one of them has changed since
    /// boot. The bootstrap and the shim's copy are sealed, so nothing there can change.
    ///
    /// # Errors
    ///
    /// [`NodeError::Replaced`] for the first object that changed.
    pub fn verify_pins(&self) -> Result<(), NodeError> {
        self.verify_objects()?;
        if let Some(pin) = &self.entry_pin {
            pin.verify()?;
        }
        Ok(())
    }

    /// Re-checks `node` and the shim only. A boot probe checks the entry a save names, so
    /// it cannot be held to the entry pin the views run from; that pin moves only on
    /// [`NodeRuntime::commit_entry`].
    ///
    /// # Errors
    ///
    /// [`NodeError::Replaced`] for the first object that changed.
    pub fn verify_objects(&self) -> Result<(), NodeError> {
        self.node_pin.verify()?;
        self.shim_pin.verify()
    }

    /// The pinned `node` descriptor: the fork keeps it, and the exec runs it.
    pub(crate) fn node_fd(&self) -> BorrowedFd<'_> {
        self.node.as_fd()
    }

    /// The sealed shim copy's descriptor: the fork keeps it, the child clears its
    /// close-on-exec flag, and `node` loads the shim from `/proc/self/fd/<n>`.
    pub(crate) fn shim_fd(&self) -> BorrowedFd<'_> {
        self.shim.as_fd()
    }

    /// The sealed bootstrap's descriptor: the fork keeps it across the exec.
    pub(crate) fn bootstrap_fd(&self) -> BorrowedFd<'_> {
        self.bootstrap.as_fd()
    }

    /// The bootstrap argument `node` is started with: the sealed module's descriptor
    /// spelled `/proc/self/fd/<n>`. `node` runs it as the main module, so it names no
    /// file; `--preserve-symlinks-main` keeps it from resolving the spelling.
    pub(crate) fn bootstrap_arg(&self) -> String {
        format!("/proc/self/fd/{}", self.bootstrap.as_raw_fd())
    }

    /// The mode this boot was prepared in. A view forked from these objects runs
    /// the bootstrap in this mode, and [`crate::fork_node_view`] checks it.
    #[must_use]
    pub const fn mode(&self) -> NodeMode {
        self.mode
    }

    /// The path of the application entry the bootstrap imports, or `None` for a Vite boot
    /// with no entry file.
    #[must_use]
    pub fn entry_path(&self) -> Option<&Path> {
        self.entry.as_deref()
    }

    /// The Vite config file a Vite boot loads (`#543`), or `None` for Vite's own lookup
    /// in the working directory. The bootstrap receives it as `--vite-config=`.
    #[must_use]
    pub fn vite_config(&self) -> Option<&Path> {
        self.vite_config.as_deref()
    }

    /// Whether a Vite boot is the `entrypoint vite` form ([`ViteBoot::Declared`]) rather than the
    /// entry-less shortcut. The bootstrap receives it as `--vite-declared=1`, and words its boot
    /// line by it.
    #[must_use]
    pub const fn vite_declared(&self) -> bool {
        self.vite_declared
    }

    /// The folder a Vite boot imports Vite from (`#578`), or `None` for a served boot. The
    /// bootstrap receives it as `--vite-install=`; Vite's own root stays the project's folder.
    #[must_use]
    pub fn vite_install(&self) -> Option<&Path> {
        self.vite_install.as_deref()
    }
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
