//! `blastit dev` records: the live-reload reason, the reload it caused, the
//! watcher that could not start, and the boot line that reports the marks.

/// What changed in `blastit dev`, and therefore why every view was reloaded
/// (§4.9 `dev.reload`).
///
/// A closed set: the five words `docs/reference/log-events.md` freezes. There
/// is deliberately no free-form arm — a reason this crate cannot name is not a
/// value it may invent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ReloadReason {
    /// A file the app loaded changed, and the app restarted to serve it.
    Loaded,
    /// A module the manifest's `preload` list names changed.
    Preload,
    /// `./Blastfile` changed.
    Blastfile,
    /// The kernel's event queue overflowed, so the changed set is unknown.
    Overflow,
    /// A Vite module of a view's graph changed: the view refreshed in place and
    /// nothing restarted.
    Hot,
}

impl ReloadReason {
    /// The name used in the JSON stream.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Loaded => "loaded",
            Self::Preload => "preload",
            Self::Blastfile => "blastfile",
            Self::Overflow => "overflow",
            Self::Hot => "hot",
        }
    }
}

/// Every view was reloaded together in `blastit dev` (§4.9 `dev.reload`).
///
/// `routes` is every route serving after the reload (or, for `hot`, the views the
/// change reached), in manifest order, and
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

/// Why the kernel refused the watcher with `EPERM`, when the process's own
/// state shows it (§4.7). Absent from the event otherwise: an `EPERM` with no
/// visible cause is just the errno.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionCause {
    /// A seccomp filter in the process refuses `fanotify_init` (a container
    /// profile, or a filter wrapped around `blastit dev`).
    Seccomp,
    /// No filter, and `CAP_SYS_ADMIN` is not held.
    Capability,
}

impl PermissionCause {
    /// The word the JSON `cause` member carries.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Seccomp => "seccomp",
            Self::Capability => "capability",
        }
    }

    /// The cause a JSON `cause` word names; any other word is not a cause this
    /// crate wrote, so the line is undecodable rather than inventing one.
    pub fn parse(word: &str) -> Option<Self> {
        Some(match word {
            "seccomp" => Self::Seccomp,
            "capability" => Self::Capability,
            _ => return None,
        })
    }
}

/// The start of a save's Python load check in `blastit dev` (`reload.check`, `info`).
///
/// One record per check, printed before the check waits on the app, so a slow import
/// is visible while it runs. `message` is the sentence a reader sees; it says which
/// check it is and what the developer's requests do meanwhile.
#[derive(Debug, Clone, PartialEq)]
pub struct ReloadCheck {
    pub(crate) message: String,
}

impl ReloadCheck {
    /// A check's start, with its sentence.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    /// The sentence, for example `live reload: checking that the Python app loads`.
    pub fn message(&self) -> &str {
        &self.message
    }
}

/// `blastit dev` could not watch anything at boot, and serves without live
/// reload (§4.7 `dev.reload.unavailable`, §4.9).
///
/// `errno` is the symbolic name (`EPERM`); a value outside the failure ladder
/// is spelled `E<number>`. `cause` is set only for an `EPERM` whose cause the
/// process can see (see [`PermissionCause`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevReloadUnavailable {
    pub(crate) errno: String,
    pub(crate) filesystem: String,
    pub(crate) cause: Option<PermissionCause>,
}

impl DevReloadUnavailable {
    /// An unavailable-watcher record, with no cause.
    pub fn new(errno: impl Into<String>, filesystem: impl Into<String>) -> Self {
        Self {
            errno: errno.into(),
            filesystem: filesystem.into(),
            cause: None,
        }
    }

    /// The same record with its cause named.
    ///
    /// `None` unless the errno is `EPERM`: a cause explains that one refusal
    /// and no other errno, so a record that names one for `ENOSPC` is refused.
    #[must_use]
    pub fn with_cause(mut self, cause: PermissionCause) -> Option<Self> {
        if self.errno != "EPERM" {
            return None;
        }
        self.cause = Some(cause);
        Some(self)
    }

    /// The symbolic errno, for example `EPERM`.
    pub fn errno(&self) -> &str {
        &self.errno
    }

    /// The filesystem type, for example `xfs`.
    pub fn filesystem(&self) -> &str {
        &self.filesystem
    }

    /// The cause of an `EPERM`, when the process showed one.
    pub fn cause(&self) -> Option<PermissionCause> {
        self.cause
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
