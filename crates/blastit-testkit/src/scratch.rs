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

use std::fs::{self, Metadata};
use std::io;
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
    if !std::thread::panicking() {
        let _ = fs::remove_dir_all(dir);
        return;
    }
    trim(dir);
    // A kept directory without its marker is invisible to the cap, so an unmarked
    // one must not stay: the write failing removes the directory.
    if fs::write(dir.join(MARKER), marker_text()).is_err() {
        refuse(dir, "cannot write the marker");
        return;
    }
    if let Some(parent) = dir.parent() {
        rotate(parent, family, dir);
    }
    eprintln!("kept for evidence: {}", shown(dir));
}

/// Removes `dir` and says why it was not kept.
fn refuse(dir: &Path, reason: &str) {
    let _ = fs::remove_dir_all(dir);
    eprintln!("not kept ({reason}): {}", shown(dir));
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
fn belongs(name: &str, family: &str) -> bool {
    name.strip_prefix(family)
        .and_then(|rest| rest.strip_prefix('-'))
        .and_then(|rest| rest.split_once('-'))
        .is_some_and(|(pid, _)| !pid.is_empty() && pid.bytes().all(|byte| byte.is_ascii_digit()))
}

/// Removes what a kept tree must not carry: sockets (dead once the case ended,
/// and upload tooling cannot read them) and regular files over [`LARGE_FILE`].
/// Symlinks are neither followed nor removed.
fn trim(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            trim(&path);
        } else if kind.is_socket()
            || (kind.is_file() && entry.metadata().is_ok_and(|meta| meta.len() > LARGE_FILE))
        {
            let _ = fs::remove_file(&path);
        }
    }
}

/// `dir` as an absolute path, for the line that names it.
fn shown(dir: &Path) -> String {
    std::path::absolute(dir)
        .unwrap_or_else(|_| dir.to_path_buf())
        .display()
        .to_string()
}
