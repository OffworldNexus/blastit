#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The probe→read-open identity wall, proven on real files in a real directory.
//!
//! Invariant: a regular file whose `(st_dev, st_ino)` changes between the
//! `O_PATH` probe and the read open is never served, and a symlink swapped in
//! at the leaf is never followed. A swapped leaf answers exactly `Hidden`.
//!
//! [`StaticRoot::resolve_with`]'s hook runs between the probe and the read open,
//! so a swap made inside it is the race [`same_inode`] exists for. Every case
//! runs on both backends, `openat2` and the per-segment `O_NOFOLLOW` walk.
//! `StaticRoot::open_with(Backend::Openat2)` falls back to the walk on a kernel
//! without `openat2`, so on such a kernel both backends run the walk.
//!
//! Maps to `TESTING_PLAN.md` §2 (standalone static sites: symlinks and path
//! traversal). The swap cannot be driven through the real binary, because
//! nothing outside the process can hook between its probe and its read, so these
//! cases run in-process on real files.
//!
//! [`same_inode`]: blastit_view_static::static_asset::same_inode

use std::cell::Cell;
use std::fs::File;
use std::io::Read;
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::{Path, PathBuf};

use blastit_manifest::Manifest;
use blastit_view_static::static_asset::{AnswerKind, Backend, StaticOutcome, StaticRoot};

/// Both backends: every case is one behaviour, asserted on each.
const BACKENDS: [Backend; 2] = [Backend::Openat2, Backend::Walk];

/// The bytes of `public/app.js` when nothing swaps it.
const APP: &str = "console.log('blastit-app-7c1e');\n";

/// The distinct content a swap plants. It must never be served.
const SWAPPED: &str = "SWAPPED-SECRET-DO-NOT-SERVE\n";

/// One scratch tree per (case, backend), removed on drop so a failing run does
/// not leave a root behind for the next one. It lives under cargo's
/// `CARGO_TARGET_TMPDIR`, which every test target in the package shares, so the
/// directory name is `{case}-{backend}-{pid}`: case names must stay distinct
/// within this file.
struct Scratch(PathBuf);

impl Scratch {
    fn new(case: &str, backend: Backend) -> Self {
        let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "toctou-wall-{case}-{backend:?}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("a scratch directory");
        Self(path)
    }

    fn root(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// One fixture file, created with its parents.
fn write(path: &Path, contents: &str) {
    std::fs::create_dir_all(path.parent().expect("a fixture parent"))
        .expect("a fixture parent directory");
    std::fs::write(path, contents).expect("a fixture file");
}

/// The inode number at `path`, without following a symlink at the leaf.
fn ino(path: &Path) -> u64 {
    std::fs::symlink_metadata(path)
        .expect("the fixture entry exists")
        .ino()
}

/// Writes `public/app.js` and `public/sub/index.html` under `dir`, then opens
/// `public` as the static root on `backend`, through the production manifest
/// parser and policy.
fn open_root(dir: &Path, backend: Backend) -> StaticRoot {
    write(&dir.join("public/app.js"), APP);
    write(
        &dir.join("public/sub/index.html"),
        "<!doctype html><h1>sub</h1>\n",
    );
    let manifest = Manifest::from_blastfile_str("static \"/\" {\n    root \"public\"\n}\n")
        .expect("the fixture manifest parses");
    StaticRoot::open_with(dir, &manifest.mounts()[0].policy, backend)
        .expect("the fixture root opens")
}

/// Resolves `segments` while a hook renames a different file over `leaf_rel`
/// (the path the probe landed on, relative to the manifest dir), and asserts the
/// answer is exactly `Hidden`. The hook is the only swap point, so the race is
/// deterministic.
fn rename_swap_is_hidden(case: &str, segments: &[&str], leaf_rel: &str) {
    for backend in BACKENDS {
        let scratch = Scratch::new(case, backend);
        let root = open_root(scratch.root(), backend);
        let leaf = scratch.root().join(leaf_rel);
        let staged = scratch.root().join(format!("{leaf_rel}.swap"));
        let probed_ino = ino(&leaf);

        let fired = Cell::new(false);
        let swapped_ino = Cell::new(0_u64);
        let swap = || {
            fired.set(true);
            write(&staged, SWAPPED);
            std::fs::rename(&staged, &leaf).expect("the swap rename");
            swapped_ino.set(ino(&leaf));
        };
        let outcome = root.resolve_with(segments, Some(&swap));

        assert!(
            fired.get(),
            "{case} on {backend:?}: the hook must run between the probe and the read open"
        );
        assert_ne!(
            probed_ino,
            swapped_ino.get(),
            "{case} on {backend:?}: the swap must install a different inode, or the case is vacuous"
        );
        let rendered = format!("{outcome:?}");
        assert_eq!(
            rendered, "Hidden",
            "{case} on {backend:?}: a swapped leaf must answer exactly Hidden with no payload; got {rendered}"
        );
    }
}

/// The control: an unswapped leaf is served, with its own bytes. Without this
/// the swap cases could pass because nothing is ever served.
#[test]
fn unswapped_leaf_is_served_with_its_bytes() {
    for backend in BACKENDS {
        let scratch = Scratch::new("allowed", backend);
        let root = open_root(scratch.root(), backend);
        let noop = || {};
        let outcome = root.resolve_with(&["app.js"], Some(&noop));
        let served = match outcome {
            StaticOutcome::File(served) => served,
            other => {
                panic!("{backend:?}: an unswapped public/app.js must be served, got {other:?}")
            }
        };
        assert_eq!(
            served.kind,
            AnswerKind::Exact,
            "{backend:?}: the served kind must be Exact"
        );
        assert_eq!(
            served.len,
            APP.len() as u64,
            "{backend:?}: the served length must equal the file's length"
        );
        let mut bytes = Vec::new();
        File::from(served.file)
            .read_to_end(&mut bytes)
            .expect("the served descriptor reads");
        assert_eq!(
            bytes,
            APP.as_bytes(),
            "{backend:?}: the bytes read back are the file's own"
        );
    }
}

/// A regular file renamed over the probed leaf: a different inode, so the
/// `(st_dev, st_ino)` comparison must refuse it.
#[test]
fn leaf_swapped_for_a_different_inode_is_hidden() {
    rename_swap_is_hidden("swap", &["app.js"], "public/app.js");
}

/// The same race through the directory-index answer: the probe lands on
/// `sub/index.html` after the directory descent, and the swap targets that
/// leaf. The hook is shared by every answer kind, so the same wall applies.
#[test]
fn directory_index_swapped_for_a_different_inode_is_hidden() {
    rename_swap_is_hidden("index-swap", &["sub"], "public/sub/index.html");
}

/// The leaf replaced by a symlink to a file outside the root. This is refused by
/// the `NO_SYMLINKS` / `O_NOFOLLOW` read open, which runs before [`same_inode`]
/// is consulted, so the assertion is the same exact `Hidden`.
#[test]
fn leaf_replaced_by_a_symlink_is_hidden() {
    for backend in BACKENDS {
        let scratch = Scratch::new("symlink", backend);
        let root = open_root(scratch.root(), backend);
        let outside = scratch.root().join("outside.txt");
        write(&outside, SWAPPED);
        let leaf = scratch.root().join("public/app.js");
        let probed_ino = ino(&leaf);

        let fired = Cell::new(false);
        let swapped_ino = Cell::new(0_u64);
        let swap = || {
            fired.set(true);
            std::fs::remove_file(&leaf).expect("the leaf can be unlinked");
            symlink(&outside, &leaf).expect("the symlink can be created");
            swapped_ino.set(ino(&leaf));
        };
        let outcome = root.resolve_with(&["app.js"], Some(&swap));

        assert!(
            fired.get(),
            "symlink on {backend:?}: the hook must run between the probe and the read open"
        );
        assert!(
            std::fs::symlink_metadata(&leaf)
                .expect("the leaf exists after the swap")
                .file_type()
                .is_symlink(),
            "symlink on {backend:?}: the swap must leave a symlink at the leaf"
        );
        assert_ne!(
            probed_ino,
            swapped_ino.get(),
            "symlink on {backend:?}: the swap must install a different inode, or the case is vacuous"
        );
        let rendered = format!("{outcome:?}");
        assert_eq!(
            rendered, "Hidden",
            "symlink on {backend:?}: a leaf replaced by a symlink must answer exactly Hidden with no payload; got {rendered}"
        );
    }
}
