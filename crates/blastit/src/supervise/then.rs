//! What a probe's answer does ([`Then`]) and what a probe is read through ([`Watch`]): the
//! two halves a probe carries besides its clock (`load_probe.rs`). Each kind of check is one
//! `LoadProbe` with one of each: a Python load, a Node load (#643), or a PHP compile (#643).

use std::os::fd::OwnedFd;
#[cfg(feature = "python")]
use std::path::PathBuf;

#[cfg(feature = "node")]
use blastit_view_node::ProbeWatch;
#[cfg(feature = "php")]
use blastit_view_php::lint::LintWatch;

use super::app_check::AppSave;
use super::load_probe::Pending;
#[cfg(feature = "node")]
use super::node_check::NodeSave;

/// What a probe's answer does, once it has ended.
pub(super) enum Then {
    /// A save not yet applied: its cycle drains when the app loads, and the save is
    /// refused when it does not.
    Drain(Box<Pending>),
    /// A draining cycle whose views are all gone: its scheduler is stopped when the app
    /// loads, and the cycle is abandoned when it does not (#537).
    Stop,
    /// A PHP save: its views reload whatever its compile check says, and a file that does
    /// not compile is one warning (#643).
    Lint(Box<AppSave>),
    /// A Node save: its views restart when the app loads, and the save is refused when it
    /// does not (#643).
    #[cfg(feature = "node")]
    Reload(Box<NodeSave>),
}

impl Then {
    /// The changed files of the save this check decides on (none for a stop, which decides a
    /// drain that was already checked). Only the Python cycle's unchecked-save warning reads it.
    #[cfg(feature = "python")]
    pub(super) fn files(&self) -> &[PathBuf] {
        match self {
            Self::Drain(pending) => &pending.files,
            Self::Stop => &[],
            Self::Lint(save) => &save.files,
            #[cfg(feature = "node")]
            Self::Reload(save) => &save.save.files,
        }
    }

    /// The check's start line: what the developer can expect while the check runs.
    pub(super) fn announcement(&self, app: &str) -> String {
        match self {
            Self::Drain(_) => format!(
                "live reload: checking that the {app} loads; the last working version still serves"
            ),
            Self::Stop => format!(
                "live reload: checking that the {app} loads before the save is applied; requests for it wait until the check answers"
            ),
            Self::Lint(_) => format!(
                "live reload: checking that the {app} compiles; the save is applied either way"
            ),
            #[cfg(feature = "node")]
            Self::Reload(_) => format!(
                "live reload: checking that the {app} loads; the last working version still serves"
            ),
        }
    }
}

/// What a probe is read through: a Python probe's stderr, a Node view's channel and
/// pipes (#643), or a PHP compile child's stderr (#643). Each is polled from the loop;
/// none is waited on.
#[cfg_attr(not(feature = "python"), allow(dead_code))]
pub(super) enum Watch {
    /// A Python probe: its stderr, non-blocking, and the tail of what it wrote so far.
    Python { stderr: OwnedFd, captured: Vec<u8> },
    /// A Node view's boot probe, polled by the view crate.
    #[cfg(feature = "node")]
    Node(Box<ProbeWatch>),
    /// A PHP entry's compile check, polled by the view crate.
    #[cfg(feature = "php")]
    Php(Box<LintWatch>),
}
