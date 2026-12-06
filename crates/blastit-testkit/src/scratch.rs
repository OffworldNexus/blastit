//! Scratch directories for a suite's fixtures, and what a case does with them
//! when it ends.
//!
//! A green case removes its directory. A red case (a panic unwinds through the
//! fixture's `Drop`) keeps it, so CI's `test-evidence` artifact holds the tree the
//! case left behind as well as the log: the files it wrote, the copies it ran and
//! the sockets it bound. Kept directories are capped and trimmed (see
//! [`release`]), so a flaky run cannot fill `/dev/shm` or the runner's disk.
//!
//! The base is the caller's: nothing here reads an environment variable.

use std::fs;
use std::io;
use std::os::unix::fs::FileTypeExt;
use std::path::{Path, PathBuf};

/// The file a kept directory carries, so later kept directories can count it.
/// Not a dotfile: upload-artifact skips hidden files, and this one says why the
/// tree is there.
pub const MARKER: &str = "kept-for-evidence";

/// At most this many kept directories per root and family in one test-binary run.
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
        Self::make(base, family, tag, crate::fs::create_private_dirs)
    }

    /// A `0755` scratch directory, for a case that a boot, an ancestor walk or a
    /// dropped uid must reach. Panics, naming the path, when it cannot be made.
    pub fn shared(base: &Path, family: &str, tag: &str) -> Self {
        Self::make(base, family, tag, crate::fs::create_dirs)
    }

    fn make(base: &Path, family: &str, tag: &str, create: fn(&Path) -> io::Result<()>) -> Self {
        let dir = base.join(format!("{family}-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        if let Err(err) = create(&dir) {
            panic!("the scratch directory {}: {err}", dir.display());
        }
        Self {
            dir,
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

/// Ends a case's scratch: removes `dir` unless the case is panicking, in which
/// case it keeps `dir` for evidence and says so on stderr.
///
/// `family` is the name prefix this run's siblings of `dir` share, so a kept
/// directory from another run is not counted. Pass `""` when `dir`'s parent is
/// this run's own root.
///
/// Past [`KEEP_CAP`] kept directories, a panicking case removes its directory
/// and prints `not kept`, so the evidence it would have held is lost. The cap
/// is approximate under concurrent failures: cases that panic at the same time
/// each count the same kept set, so up to `KEEP_CAP` plus the number of
/// simultaneous failures can be kept.
pub fn release(dir: &Path, family: &str) {
    if !std::thread::panicking() {
        let _ = fs::remove_dir_all(dir);
        return;
    }
    let kept = dir.parent().map_or(0, |parent| kept_in(parent, family));
    if kept >= KEEP_CAP {
        refuse(dir, &format!("cap of {KEEP_CAP} kept dirs reached"));
        return;
    }
    trim(dir);
    // A kept directory without its marker is invisible to the cap, so an
    // unmarked one must not stay: the write failing removes the directory.
    if fs::write(dir.join(MARKER), marker_text()).is_err() {
        refuse(dir, "cannot write the marker");
        return;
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

/// The marked directories directly under `parent` whose name starts with `family`.
fn kept_in(parent: &Path, family: &str) -> usize {
    let Ok(entries) = fs::read_dir(parent) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|entry| {
            entry.file_name().to_string_lossy().starts_with(family)
                && entry.path().join(MARKER).is_file()
        })
        .count()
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
