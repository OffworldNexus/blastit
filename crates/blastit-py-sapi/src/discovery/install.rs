//! The `uv` steps a refusal prints, spelled once.
//!
//! `uv python install` fetches a **stable** release, so the minor a refusal names
//! is the newest stable row of `packaging/languages.tsv` ([`PREFERRED_MINORS`]),
//! never a pre-release: today that is `3.15`, and `3.16` is nightly-only.
//! `uv venv --clear` replaces the project's `.venv`, which a plain `uv venv`
//! refuses while another minor's tree is in it. A `.python-version` or a
//! `requires-python` that names the unsupported minor is named as well, because a
//! fix that leaves it in place makes the next `uv sync` build the old minor again.

use std::fs;
use std::path::Path;

use crate::{DEFAULT_MINOR, PREFERRED_MINORS};

/// The CPython release a refusal tells a developer to install, dotted (`3.15`).
pub(super) fn install_minor() -> String {
    PREFERRED_MINORS
        .first()
        .map_or_else(|| DEFAULT_MINOR.to_owned(), |minor| format!("3.{minor}"))
}

/// Which of the project's files pin the unsupported minor.
///
/// Read from the Blastfile's directory only, the directory `uv` reads for a
/// project, so a parent directory's pin is never blamed on this project.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pins {
    /// `.python-version` names the minor on its first non-empty line.
    pub python_version: bool,
    /// `pyproject.toml`'s `requires-python` names the minor.
    pub requires_python: bool,
}

impl Pins {
    /// Reads both files for `found`, the dotted minor (`3.12`).
    #[must_use]
    pub fn read(manifest_dir: &Path, found: &str) -> Self {
        let python_version = fs::read_to_string(manifest_dir.join(".python-version"))
            .ok()
            .and_then(|text| {
                text.lines()
                    .map(str::trim)
                    .find(|line| !line.is_empty())
                    .map(|line| names_minor(line, found))
            })
            .unwrap_or(false);
        let requires_python =
            fs::read_to_string(manifest_dir.join("pyproject.toml")).is_ok_and(|text| {
                text.lines()
                    .map(str::trim)
                    .any(|line| line.starts_with("requires-python") && line.contains(found))
            });
        Self {
            python_version,
            requires_python,
        }
    }

    /// Whether any of the files pins the minor.
    fn any(self) -> bool {
        self.python_version || self.requires_python
    }
}

/// `3.12`, `3.12.4` and `3.12.0a1` name `3.12`; `3.120` does not.
fn names_minor(line: &str, found: &str) -> bool {
    line == found
        || line
            .strip_prefix(found)
            .is_some_and(|rest| rest.starts_with('.'))
}

/// The fix a refusal prints after its colon, for the unsupported minor `found`.
pub(super) fn fix(found: &str, pins: Pins) -> String {
    let install = install_minor();
    if !pins.any() {
        return format!("run uv python install {install} && uv venv --python {install} --clear");
    }
    let requires = if pins.requires_python {
        format!(", and edit requires-python in pyproject.toml (it names {found} too)")
    } else {
        String::new()
    };
    format!(
        "run uv python install {install} && uv python pin {install} && uv venv --python \
         {install} --clear{requires}"
    )
}
