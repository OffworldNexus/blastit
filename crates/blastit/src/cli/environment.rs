//! The variables the command line reads itself (R19): `PORT`, the fallback of
//! `blastit dev --port`; `BLASTIT_PRESET`, which is checked before stage 0 reads
//! capabilities, so a misspelled name is named for what it is (`A-11`); and the
//! handoff's switches and paths (`cli/handoff.rs`, §4).
//!
//! They are read here, at the composition root, and nowhere below it. Stage 0's
//! configuration (`config/env.rs`) stays the boot's own read.

use std::ffi::OsString;
use std::path::PathBuf;

use blastit_term::blocks::Refusal;

use super::args::port_value;
use super::handoff::{DONE, NO_HANDOFF};
use super::preset;
use super::refuse::plain;
use crate::config::Preset;

/// The port `blastit dev` binds when neither `--port` nor `PORT` names one.
const DEFAULT_DEV_PORT: u16 = 8080;

/// The variable that names an activated virtual environment (`VIRTUAL_ENV`).
const VIRTUAL_ENV: &str = "VIRTUAL_ENV";

/// The one variable that names a path to the handoff (`BLASTIT_BIN`).
const EXPLICIT: &str = "BLASTIT_BIN";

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
}

impl Handoff {
    /// Reads the handoff's variables and the working directory, once.
    pub(super) fn read() -> Self {
        let set = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
        let done = set(DONE).is_some();
        let disabled =
            std::env::var_os(NO_HANDOFF).is_some_and(|value| !value.is_empty() && value != "0");
        Self {
            off: done || disabled,
            venv: set(VIRTUAL_ENV).map(PathBuf::from),
            explicit: set(EXPLICIT).map(PathBuf::from),
            cwd: std::env::current_dir().ok(),
        }
    }
}

/// The port `blastit dev` binds: `PORT` when it is set, else `8080`.
///
/// # Errors
///
/// A refusal naming `PORT` when its value is not a port.
pub(super) fn dev_port() -> Result<u16, Refusal> {
    match std::env::var("PORT") {
        Ok(value) => port_value(&value)
            .map_err(|reason| plain(&format!("PORT: {reason}"), None, Some("blastit dev --help"))),
        Err(std::env::VarError::NotPresent) => Ok(DEFAULT_DEV_PORT),
        Err(std::env::VarError::NotUnicode(_)) => Err(plain(
            "PORT: the value is not valid UTF-8",
            None,
            Some("blastit dev --help"),
        )),
    }
}

/// The refusal for a `BLASTIT_PRESET` that names no preset, when no `--preset` was
/// given. `None` when there is nothing to refuse.
pub(super) fn preset_refusal(flag: Option<&str>) -> Option<Refusal> {
    if flag.is_some() {
        return None;
    }
    let value: OsString = std::env::var_os("BLASTIT_PRESET")?;
    let Ok(value) = value.into_string() else {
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
