//! The `uv` steps a refusal prints, spelled once.
//!
//! `uv python install` fetches a **stable** release, so the minor a refusal names
//! is the newest stable row of `packaging/languages.tsv` ([`PREFERRED_MINORS`]),
//! never a pre-release: today that is `3.15`, and `3.16` is nightly-only.
//! `uv venv --clear` replaces the project's `.venv`, which a plain `uv venv`
//! refuses while another minor's tree is in it. `uv sync` rebuilds the project
//! against the new interpreter. A `.python-version` or a `requires-python` that
//! names the unsupported minor is named as well, because a fix that leaves it in
//! place makes the next `uv sync` build the old minor again.

use std::fs;
use std::io::Read;
use std::path::Path;

use crate::{DEFAULT_MINOR, PREFERRED_MINORS, SUPPORTED_MINORS};

/// The largest pin file that is read. A `.python-version` is one line and a
/// `pyproject.toml` a few kilobytes; a bigger file counts as no pin at all.
const PIN_FILE_LIMIT: usize = 64 * 1024;

/// The CPython release a refusal tells a developer to install, dotted (`3.15`).
pub(crate) fn install_minor() -> String {
    PREFERRED_MINORS
        .first()
        .map_or_else(|| DEFAULT_MINOR.to_owned(), |minor| format!("3.{minor}"))
}

/// The oldest minor a WSGI view runs on, dotted (`3.13`): the floor a
/// `requires-python` is raised to, read from the same generated table as
/// [`SUPPORTED_MINORS`].
fn floor_minor() -> String {
    SUPPORTED_MINORS
        .iter()
        .copied()
        .min()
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
    /// Reads both files in `manifest_dir` for `found`, the dotted minor (`3.12`).
    ///
    /// A file that is missing, not a regular file, over 64 KiB or not UTF-8 counts
    /// as no pin: a refusal never waits on, or reads more than, the files it names.
    #[must_use]
    pub fn read(manifest_dir: &Path, found: &str) -> Self {
        Self {
            python_version: read_pin_file(&manifest_dir.join(".python-version"))
                .is_some_and(|text| names_python_version(&text, found)),
            requires_python: read_pin_file(&manifest_dir.join("pyproject.toml"))
                .is_some_and(|text| names_requires_python(&text, found)),
        }
    }

    /// Whether any of the files pins the minor.
    fn any(self) -> bool {
        self.python_version || self.requires_python
    }
}

/// A pin file's text, read only when it is a regular file of at most
/// [`PIN_FILE_LIMIT`] bytes. The metadata is asked before the file is opened,
/// because opening a FIFO blocks until a writer appears.
fn read_pin_file(path: &Path) -> Option<String> {
    if !fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(u64::try_from(PIN_FILE_LIMIT + 1).ok()?)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > PIN_FILE_LIMIT {
        return None;
    }
    String::from_utf8(bytes).ok()
}

/// Whether `.python-version`'s first non-empty line names `found`, after an
/// optional `cpython@` prefix (`cpython@3.12` is what `uv python pin` may write).
fn names_python_version(text: &str, found: &str) -> bool {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| line.strip_prefix("cpython@").unwrap_or(line))
        .is_some_and(|version| names_minor(version, found))
}

/// Whether `pyproject.toml`'s `requires-python` value names `found`.
///
/// The specifiers are compared token by token: `>=3.12` and `==3.12.*` name 3.12,
/// while `>=3.120` and `>=3.13` do not. A trailing comment is not read.
fn names_requires_python(text: &str, found: &str) -> bool {
    text.lines().map(str::trim).any(|line| {
        let Some(value) = line
            .strip_prefix("requires-python")
            .map(str::trim_start)
            .and_then(|rest| rest.strip_prefix('='))
        else {
            return false;
        };
        let value = value.split('#').next().unwrap_or(value);
        value
            .split(|c: char| !(c.is_ascii_digit() || c == '.'))
            .map(|token| token.trim_end_matches('.'))
            .any(|token| names_minor(token, found))
    })
}

/// `3.12`, `3.12.4` and `3.12.0a1` name `3.12`; `3.120` does not.
fn names_minor(line: &str, found: &str) -> bool {
    line == found
        || line
            .strip_prefix(found)
            .is_some_and(|rest| rest.starts_with('.'))
}

/// The fix a refusal prints after its colon, for the unsupported minor `found`.
///
/// The bare `uv` steps come first. With a pin, the notes about the pin files follow
/// after ` # `, a shell comment: pasting the whole line runs the steps and nothing
/// else. Without a pin the fix is the bare steps alone.
pub(super) fn fix(found: &str, pins: Pins) -> String {
    let install = install_minor();
    if !pins.any() {
        return format!(
            "run uv python install {install} && uv venv --python {install} --clear && uv sync"
        );
    }
    let mut notes = Vec::new();
    if pins.python_version {
        notes.push(format!(
            "uv python pin rewrites .python-version, which names {found}"
        ));
    }
    if pins.requires_python {
        let floor = floor_minor();
        notes.push(format!(
            "if pyproject.toml's requires-python names {found}, set it to \">={floor}\" so uv sync keeps {floor} or newer"
        ));
    }
    let notes = notes.join("; ");
    format!(
        "run uv python install {install} && uv python pin {install} && uv venv --python \
         {install} --clear && uv sync # {notes}"
    )
}
