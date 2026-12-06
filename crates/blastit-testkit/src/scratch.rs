//! Scratch directories for a suite's fixtures, and what a case does with them
//! when it ends (ADR-0019 point 5).
//!
//! A scratch directory is `<base>/<family>-<pid>-<tag>`, made by an exclusive
//! `mkdir`. A name that is taken, such as a kept tree from a dead run under a
//! recycled pid, gets a numeric suffix (`-1`, `-2`, …); an existing directory is
//! never reused or removed. There is no per-pid parent, so no empty root is left.
//!
//! A green case removes its directory. A red case (a panic unwinds through the
//! fixture's `Drop`) keeps it, so CI's `test-evidence` artifact holds the tree the
//! case left behind as well as the log: the files it wrote, the copies it ran and
//! the sockets it bound. A kept tree is trimmed and keeps its modes (see
//! [`release`]), and at most [`KEEP_CAP`] kept directories of a family survive in
//! a base, across runs.
//!
//! The base is the caller's: nothing here reads an environment variable.

use std::fs::{self, Metadata, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::FileTypeExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The file a kept directory carries, so later kept directories can count it.
/// Not a dotfile: upload-artifact skips hidden files, and this one says why the
/// tree is there.
pub const MARKER: &str = "kept-for-evidence";

/// At most this many kept directories of one family survive in one base, across runs.
pub const KEEP_CAP: usize = 20;

/// Regular files above this size are removed from a kept directory. A copied
/// `blastit` is ~177 MB and is reproducible from the build, so it is not evidence.
const LARGE_FILE: u64 = 16 << 20;

/// A scratch directory `<base>/<family>-<pid>-<tag>`. Dropping it ends the case:
/// see [`release`].
pub struct Scratch {
    dir: PathBuf,
    family: String,
}

impl Scratch {
    /// A `0700` scratch directory, for a case only the test's own uid reaches.
    /// Panics, naming the path, when it cannot be made.
    pub fn private(base: &Path, family: &str, tag: &str) -> Self {
        Self::make(base, family, tag, true)
    }

    /// A `0755` scratch directory, for a case that a boot, an ancestor walk or a
    /// dropped uid must reach. Panics, naming the path, when it cannot be made.
    pub fn shared(base: &Path, family: &str, tag: &str) -> Self {
        Self::make(base, family, tag, false)
    }

    fn make(base: &Path, family: &str, tag: &str, private: bool) -> Self {
        assert!(
            !ends_in_digits(family),
            "the scratch family {family:?} ends in `-<digits>`: another family would count its directories as pids; rename it"
        );
        crate::fs::create_dirs(base)
            .unwrap_or_else(|err| panic!("the scratch base {}: {err}", base.display()));
        Self {
            dir: claim(base, family, tag, private),
            family: family.to_owned(),
        }
    }

    /// The scratch directory itself.
    pub fn path(&self) -> &Path {
        &self.dir
    }

    /// Writes `bytes` to `rel` under the directory, creating its parents, and
    /// returns the full path. Panics, naming the path, when it cannot.
    pub fn write(&self, rel: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
        let path = self.dir.join(rel);
        if let Some(parent) = path.parent() {
            crate::fs::create_dirs(parent).unwrap_or_else(|err| {
                panic!("a fixture parent directory {}: {err}", parent.display())
            });
        }
        fs::write(&path, bytes)
            .unwrap_or_else(|err| panic!("a fixture file {}: {err}", path.display()));
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        release(&self.dir, &self.family);
    }
}

/// Makes `<base>/<family>-<pid>-<tag>` exclusively, or the first `-<n>` suffix
/// that is free. An existing entry, a symlink included, is never reused, followed
/// or removed. Panics on any error other than `AlreadyExists`, naming the path.
fn claim(base: &Path, family: &str, tag: &str, private: bool) -> PathBuf {
    let stem = format!("{family}-{}-{tag}", std::process::id());
    let mut attempt = 0_u32;
    loop {
        let name = if attempt == 0 {
            stem.clone()
        } else {
            format!("{stem}-{attempt}")
        };
        let dir = base.join(name);
        let made = if private {
            crate::fs::create_new_private_dir(&dir)
        } else {
            crate::fs::create_new_dir(&dir)
        };
        match made {
            Ok(()) => return dir,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => attempt += 1,
            Err(err) => panic!("the scratch directory {}: {err}", dir.display()),
        }
    }
}

/// Ends a case's scratch: removes `dir` unless the case is panicking, in which
/// case it keeps `dir` for evidence and says so on stderr.
///
/// `family` is the family `dir` was made under: the name before its pid, so
/// `e2e` for `e2e-<pid>-<tag>`. Kept directories of another family, such as
/// `e2e-node-<pid>-…` under `e2e`, are not counted or removed.
///
/// A kept directory is trimmed (sockets and files over 16 MiB go) and gets the
/// marker. Then the family's kept directories under `dir`'s base are capped at
/// [`KEEP_CAP`]: the oldest by `(marker mtime, name)` are removed, so the newest
/// evidence wins across runs. `dir` itself is never removed by its own release.
/// Concurrent removals of the same directory are benign.
///
/// `release` changes no file mode. A kept tree can hold a symlink a test planted
/// on purpose, and a chmod through one would widen a host file.
pub fn release(dir: &Path, family: &str) {
    finish(dir, family, !std::thread::panicking());
}

/// Ends a case's scratch tree with the verdict `passed`. A passed case removes
/// `dir`. A failed one keeps it, exactly as a panicking [`release`] does: the tree
/// is trimmed, gets the marker, the family's kept directories under its base are
/// capped, and the kept path is named on stderr.
///
/// Harnesses that run their cases on the main thread (`harness = false`) call this
/// with their own verdict, because `thread::panicking()` is false there.
///
/// A failed tree whose marker cannot be created is named as
/// `kept for evidence (no marker)` and left in place: it is invisible to the cap,
/// which is accepted, because removing it would lose the evidence.
#[expect(
    clippy::disallowed_methods,
    reason = "this is the one place a case's scratch tree is removed: a passed case removes what it made, and a failed tree is only trimmed"
)]
pub fn finish(dir: &Path, family: &str, passed: bool) {
    if passed {
        let _ = fs::remove_dir_all(dir);
        return;
    }
    trim(dir);
    if let Err(err) = write_marker(dir) {
        eprintln!("cannot write the marker in {}: {err}", shown(dir));
        eprintln!("kept for evidence (no marker): {}", shown(dir));
        return;
    }
    if let Some(parent) = dir.parent() {
        rotate(parent, family, dir);
    }
    eprintln!("kept for evidence: {}", shown(dir));
}

/// Creates the marker exclusively: an entry already at that name, a symlink
/// included, is an error. It is never followed, reused or overwritten.
fn write_marker(dir: &Path) -> io::Result<()> {
    let mut marker = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dir.join(MARKER))?;
    marker.write_all(marker_text().as_bytes())
}

/// The marker's text: the test thread that failed, so the kept tree names its case.
fn marker_text() -> String {
    let case = std::thread::current()
        .name()
        .unwrap_or("unnamed")
        .to_owned();
    format!(
        "kept by a failing e2e case (thread `{case}`): this tree is the evidence for that failure\n"
    )
}

/// Removes the oldest kept directories of `family` under `parent` until at most
/// [`KEEP_CAP`] remain, oldest first by `(marker mtime, name)`. `keep`, the case
/// that has just kept its tree, is never removed. A kept directory whose marker
/// has no readable mtime is not counted.
#[expect(
    clippy::disallowed_methods,
    reason = "the cap removes the oldest kept evidence of this family and nothing else"
)]
fn rotate(parent: &Path, family: &str, keep: &Path) {
    let Ok(entries) = fs::read_dir(parent) else {
        return;
    };
    let mut kept: Vec<(SystemTime, String, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !belongs(&name, family) {
                return None;
            }
            let path = entry.path();
            let marker = fs::metadata(path.join(MARKER))
                .ok()
                .filter(Metadata::is_file)?;
            Some((marker.modified().ok()?, name, path))
        })
        .collect();
    kept.sort();
    let excess = kept.len().saturating_sub(KEEP_CAP);
    for (_, _, path) in kept
        .into_iter()
        .filter(|(_, _, path)| path != keep)
        .take(excess)
    {
        match fs::remove_dir_all(&path) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => eprintln!("could not remove old evidence {}: {err}", shown(&path)),
        }
    }
}

/// Whether `name` is a `<family>-<pid>-…` directory: the family, a dash, then a
/// decimal pid and a dash. `e2e` does not match `e2e-node-…`, whose segment after
/// the dash is not a pid.
///
/// The rule is sound only while no family ends in `-<digits>`: `e2e-1` would own
/// `e2e-1-<pid>-…`, and `e2e` would count that directory as its own. [`Scratch`]
/// refuses such a family (see [`ends_in_digits`]), so the rule holds for every
/// family this module makes.
fn belongs(name: &str, family: &str) -> bool {
    name.strip_prefix(family)
        .and_then(|rest| rest.strip_prefix('-'))
        .and_then(|rest| rest.split_once('-'))
        .is_some_and(|(pid, _)| !pid.is_empty() && pid.bytes().all(|byte| byte.is_ascii_digit()))
}

/// Whether `family` ends in `-<digits>`, the one shape [`belongs`] reads as a pid.
fn ends_in_digits(family: &str) -> bool {
    family
        .rsplit_once('-')
        .is_some_and(|(_, tail)| !tail.is_empty() && tail.bytes().all(|byte| byte.is_ascii_digit()))
}

/// Removes what a kept tree must not carry: sockets (dead once the case ended,
/// and upload tooling cannot read them) and regular files over [`LARGE_FILE`].
/// Symlinks are neither followed nor removed.
fn trim(dir: &Path) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) => {
            eprintln!("could not read {} to trim it: {err}", shown(dir));
            return;
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => {
                eprintln!("could not list {}: {err}", shown(dir));
                continue;
            }
        };
        let path = entry.path();
        let kind = match entry.file_type() {
            Ok(kind) => kind,
            Err(err) => {
                eprintln!("could not stat {}: {err}", shown(&path));
                continue;
            }
        };
        if kind.is_dir() {
            trim(&path);
        } else if kind.is_socket()
            || (kind.is_file() && entry.metadata().is_ok_and(|meta| meta.len() > LARGE_FILE))
        {
            remove_trimmed(&path);
        }
    }
}

/// Removes one trimmed file. A failure is named, so a kept tree never keeps what
/// it was meant to drop without saying so.
fn remove_trimmed(path: &Path) {
    if let Err(err) = fs::remove_file(path) {
        eprintln!("could not trim {}: {err}", shown(path));
    }
}

/// `dir` as an absolute path, for the line that names it.
fn shown(dir: &Path) -> String {
    std::path::absolute(dir)
        .unwrap_or_else(|_| dir.to_path_buf())
        .display()
        .to_string()
}
