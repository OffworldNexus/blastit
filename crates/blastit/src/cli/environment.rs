//! The variables the command line reads itself (R19): `PORT`, the fallback of
//! `blastit dev --port`; `BLASTIT_PRESET`, which is checked before stage 0 reads
//! capabilities, so a misspelled name is named for what it is (`A-11`); and the
//! handoff's switches and paths (`cli/handoff.rs`, §4).
//!
//! They come from the snapshot the composition root took, and nowhere else in `cli`.
//! Stage 0's
//! configuration (`config/env.rs`) stays the boot's own read.

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

use blastit_term::blocks::{Refusal, plain};

use super::args::port_value;
use super::handoff::{DONE, NO_HANDOFF};
use super::preset;
use crate::config::Preset;

/// The port `blastit dev` binds when neither `--port` nor `PORT` names one.
const DEFAULT_DEV_PORT: u16 = 8080;

/// The variable that names an activated virtual environment (`VIRTUAL_ENV`).
const VIRTUAL_ENV: &str = "VIRTUAL_ENV";

/// The one variable that names a path to the handoff (`BLASTIT_BIN`).
const EXPLICIT: &str = "BLASTIT_BIN";

/// The process environment, read once at the root: every entry in the order the
/// kernel gave it, each key and value kept as bytes, so a value that is not UTF-8
/// reaches the replacement image unchanged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Snapshot(Vec<(OsString, OsString)>);

impl Snapshot {
    /// Reads the process environment.
    pub(super) fn read() -> Self {
        Self::new(std::env::vars_os().collect())
    }

    /// A snapshot of `entries`, in order.
    pub(super) fn new(entries: Vec<(OsString, OsString)>) -> Self {
        Self(entries)
    }

    /// Every entry, in order.
    pub(super) fn entries(&self) -> &[(OsString, OsString)] {
        &self.0
    }

    /// The value of `name`: the first entry that has it, as `getenv` answers.
    pub(super) fn get(&self, name: &str) -> Option<&OsStr> {
        self.0
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_os_str())
    }
}

/// What the handoff reads from the process, read once at the root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Handoff {
    /// A handoff already happened (`BLASTIT_HANDOFF_DONE` is set and not empty), or
    /// the user turned it off (`BLASTIT_NO_LOCAL_HANDOFF`, not empty and not `0`).
    pub(super) off: bool,
    /// `VIRTUAL_ENV`, when it is set and not empty.
    pub(super) venv: Option<PathBuf>,
    /// `BLASTIT_BIN`, the one explicit candidate, when it is set and not empty.
    pub(super) explicit: Option<PathBuf>,
    /// The working directory, or `None` when it cannot be named.
    pub(super) cwd: Option<PathBuf>,
    /// The environment the replacement image is started with (§4 step 6).
    pub(super) environment: Snapshot,
}

impl Handoff {
    /// Reads the handoff's variables from `environment`, and the working directory.
    pub(super) fn read(environment: Snapshot) -> Self {
        let set = |name: &str| environment.get(name).filter(|value| !value.is_empty());
        let done = set(DONE).is_some();
        let disabled = environment
            .get(NO_HANDOFF)
            .is_some_and(|value| !value.is_empty() && value != "0");
        let venv = set(VIRTUAL_ENV).map(PathBuf::from);
        let explicit = set(EXPLICIT).map(PathBuf::from);
        Self {
            off: done || disabled,
            venv,
            explicit,
            cwd: std::env::current_dir().ok(),
            environment,
        }
    }
}

/// The port `blastit dev` binds: `PORT` from the root's snapshot when it is set,
/// else `8080`.
///
/// # Errors
///
/// A refusal naming `PORT` when its value is not a port.
pub(super) fn dev_port(snapshot: &Snapshot) -> Result<u16, Refusal> {
    let Some(value) = snapshot.get("PORT") else {
        return Ok(DEFAULT_DEV_PORT);
    };
    let Some(value) = value.to_str() else {
        return Err(plain(
            "PORT: the value is not valid UTF-8",
            None,
            Some("blastit dev --help"),
        ));
    };
    port_value(value)
        .map_err(|reason| plain(&format!("PORT: {reason}"), None, Some("blastit dev --help")))
}

/// The refusal for a `BLASTIT_PRESET` (from the root's snapshot) that names no preset,
/// when no `--preset` was given. `None` when there is nothing to refuse.
pub(super) fn preset_refusal(flag: Option<&str>, snapshot: &Snapshot) -> Option<Refusal> {
    if flag.is_some() {
        return None;
    }
    let value = snapshot.get("BLASTIT_PRESET")?;
    let Some(value) = value.to_str() else {
        return Some(plain(
            "BLASTIT_PRESET: the value is not valid UTF-8",
            None,
            Some("blastit --help"),
        ));
    };
    let name = value.trim();
    if name.is_empty() || Preset::find(name).is_some() {
        return None;
    }
    Some(preset::unknown(name, Some("BLASTIT_PRESET")))
}
