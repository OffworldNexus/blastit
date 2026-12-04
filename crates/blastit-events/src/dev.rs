//! `blastit dev` records: the live-reload reason, the reload it caused, the
//! watcher that could not start, and the boot line that reports the marks.

/// What changed in `blastit dev`, and therefore why every view was reloaded
/// (§4.9 `dev.reload`).
///
/// A closed set: the four words `docs/reference/log-events.md` freezes. There
/// is deliberately no free-form arm — a reason this crate cannot name is not a
/// value it may invent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ReloadReason {
    /// A file the app loaded changed.
    Loaded,
    /// A module the manifest's `preload` list names changed.
    Preload,
    /// `./Blastfile` changed.
    Blastfile,
    /// The kernel's event queue overflowed, so the changed set is unknown.
    Overflow,
}

impl ReloadReason {
    /// The name used in the JSON stream.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Loaded => "loaded",
            Self::Preload => "preload",
            Self::Blastfile => "blastfile",
            Self::Overflow => "overflow",
        }
    }
}

/// Every view was reloaded together in `blastit dev` (§4.9 `dev.reload`).
///
/// `routes` is every route serving after the reload, in manifest order, and
/// `files` the absolute paths that triggered it, sorted. Both arrays are cut
/// from the tail, whole entries only, when the encoded event would pass
/// [`crate::MAX_EVENT_BYTES`]; the *transaction* is never bounded by the log, so
/// every route and file still takes part in the reload itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevReload {
    pub(crate) routes: Vec<String>,
    pub(crate) files: Vec<String>,
    pub(crate) reason: ReloadReason,
}

impl DevReload {
    /// A reload record.
    pub fn new(routes: Vec<String>, files: Vec<String>, reason: ReloadReason) -> Self {
        Self {
            routes,
            files,
            reason,
        }
    }

    /// Every route serving after the reload, in manifest order.
    pub fn routes(&self) -> &[String] {
        &self.routes
    }

    /// The absolute paths that triggered the reload, sorted.
    pub fn files(&self) -> &[String] {
        &self.files
    }

    /// What changed.
    pub fn reason(&self) -> ReloadReason {
        self.reason
    }
}

/// `blastit dev` could not watch anything at boot, and serves without live
/// reload (§4.7 `dev.reload.unavailable`, §4.9).
///
/// `errno` is the symbolic name (`EPERM`); a value outside the failure ladder
/// is spelled `E<number>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevReloadUnavailable {
    pub(crate) errno: String,
    pub(crate) filesystem: String,
}

impl DevReloadUnavailable {
    /// An unavailable-watcher record.
    pub fn new(errno: impl Into<String>, filesystem: impl Into<String>) -> Self {
        Self {
            errno: errno.into(),
            filesystem: filesystem.into(),
        }
    }

    /// The symbolic errno, for example `EPERM`.
    pub fn errno(&self) -> &str {
        &self.errno
    }

    /// The filesystem type, for example `overlayfs`.
    pub fn filesystem(&self) -> &str {
        &self.filesystem
    }
}

/// `blastit dev`'s live-reload boot line as an event (§4.7 `reload`).
///
/// One per boot whose marking pass actually placed marks: `directories` is how
/// many directories it marked, and the human form spells `1 directory` in the
/// singular. It is an event so that it takes the same columns as every other
/// line and the JSON stream carries it too, rather than a free-text line beside
/// the stream that no reader could parse and no column lined up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReloadBoot {
    pub(crate) directories: u32,
}

impl ReloadBoot {
    /// The boot line's record, from the marks the pass placed.
    pub fn new(directories: u32) -> Self {
        Self { directories }
    }

    /// How many directories the marking pass placed.
    pub fn directories(&self) -> u32 {
        self.directories
    }
}
