//! The e2e scratch guard, driven through `blastit_testkit::scratch` (ADR-0019
//! point 5): a green case leaves nothing under its base, a red case keeps its
//! tree with its marker and its modes, and the cap is across runs. The newest
//! `KEEP_CAP` kept directories of a family survive, and a family does not count
//! another family's directories.
//!
//! A failing case is a panic, so the panic is what these tests inject: each case
//! runs inside `catch_unwind`, and the unwinding drops its `Scratch` the way a
//! failed assertion would. Every test has its own base under
//! `CARGO_TARGET_TMPDIR`, never `/dev/shm`, so the counts it asserts are its own.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs::{self, File, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use blastit_testkit::scratch::{KEEP_CAP, MARKER, Scratch};

/// Above the 16 MiB a kept directory may hold, so the trim must remove it.
const LARGE: usize = 17 << 20;

/// The seconds after the Unix epoch of the oldest pinned marker (2001-09-09).
const EARLIER: u64 = 1_000_000_000;

/// This test's own base: `CARGO_TARGET_TMPDIR/scratch-evidence-<name>`, emptied
/// first, since the directory is this test's alone.
#[expect(
    clippy::disallowed_methods,
    reason = "empties this test's own base before the case: a reset of the fixture root the counts are taken from, not a scratch tree"
)]
fn test_base(name: &str) -> PathBuf {
    let base = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("scratch-evidence-{name}"));
    let _ = fs::remove_dir_all(&base);
    blastit_testkit::fs::create_dirs(&base).expect("the test's own base");
    base
}

/// Panics inside a `Scratch` named `tag` under `base`, after writing into it and
/// giving it a `0750` subdirectory, and returns the directory the case had.
/// `large` adds a file over the trim threshold.
fn failing_case(base: &Path, tag: &str, large: bool) -> PathBuf {
    let mut dir = PathBuf::new();
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let scratch = Scratch::private(base, "e2e", tag);
        scratch.write("note.txt", "the evidence");
        scratch.write("inner/small.txt", "kept with its subdirectory");
        if large {
            scratch.write("big.bin", vec![0u8; LARGE]);
        }
        let inner = scratch.path().join("inner");
        fs::set_permissions(&inner, Permissions::from_mode(0o750)).expect("the inner mode");
        dir = scratch.path().to_path_buf();
        panic!("the case failed on purpose");
    }));
    assert!(outcome.is_err(), "the case must panic");
    dir
}

/// A kept directory an earlier run left: `name` under `base`, with its marker's
/// mtime pinned to `EARLIER + secs`.
fn pinned(base: &Path, name: &str, secs: u64) -> PathBuf {
    let dir = base.join(name);
    blastit_testkit::fs::create_dirs(&dir).expect("a pinned kept directory");
    let marker = dir.join(MARKER);
    fs::write(&marker, "kept by an earlier run\n").expect("the pinned marker");
    File::options()
        .write(true)
        .open(&marker)
        .expect("open the pinned marker")
        .set_modified(UNIX_EPOCH + Duration::from_secs(EARLIER + secs))
        .expect("pin the marker's mtime");
    dir
}

/// The names of the kept directories (the ones carrying the marker) under `base`.
fn kept_names(base: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(base)
        .expect("the base")
        .flatten()
        .filter(|entry| entry.path().join(MARKER).is_file())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// The permission bits of `path`, without its file type.
fn mode(path: &Path) -> u32 {
    fs::metadata(path)
        .expect("the kept path")
        .permissions()
        .mode()
        & 0o777
}

#[test]
fn a_green_case_leaves_nothing_under_its_base() {
    let base = test_base("green");
    {
        let scratch = Scratch::private(&base, "e2e", "green");
        scratch.write("note.txt", "gone after a green case");
    }
    assert_eq!(
        fs::read_dir(&base).expect("the base").count(),
        0,
        "a green case leaves nothing under its base"
    );
}

#[test]
fn a_red_case_keeps_its_tree_with_its_marker_and_its_modes() {
    let base = test_base("red");
    let kept = failing_case(&base, "red-one", true);
    assert!(
        kept.join("note.txt").is_file(),
        "the kept case keeps its files"
    );
    assert!(
        kept.join(MARKER).is_file(),
        "the kept case carries the marker"
    );
    assert!(
        !kept.join("big.bin").exists(),
        "a file over 16 MiB is trimmed before the directory is kept"
    );
    assert_eq!(
        mode(&kept),
        0o700,
        "release changes no mode: the private leaf stays 0700"
    );
    assert_eq!(
        mode(&kept.join("inner")),
        0o750,
        "release changes no mode: a nested 0750 directory stays 0750"
    );
}

#[test]
fn the_newest_kept_directories_survive_across_runs() {
    let base = test_base("cap");
    // Kept by earlier runs (other pids), more than the cap, oldest first.
    let earlier_count = KEEP_CAP + 5;
    let earlier: Vec<PathBuf> = (0..earlier_count)
        .map(|index| {
            pinned(
                &base,
                &format!("e2e-{}-earlier-{index}", 90_000 + index),
                index as u64,
            )
        })
        .collect();
    // One more red case: the total is over the cap, so the oldest go.
    let newcomer = failing_case(&base, "newcomer", false);

    let excess = earlier_count + 1 - KEEP_CAP;
    assert_eq!(
        kept_names(&base).len(),
        KEEP_CAP,
        "at most {KEEP_CAP} kept directories of a family survive a base"
    );
    for (index, dir) in earlier.iter().enumerate() {
        assert_eq!(
            dir.exists(),
            index >= excess,
            "the oldest go and the newest survive: {} (index {index})",
            dir.display()
        );
    }
    assert!(
        newcomer.join(MARKER).is_file(),
        "the newest evidence, the case that just failed, is kept"
    );
}

#[test]
fn a_suffixed_kept_directory_of_the_family_is_counted_and_rotated() {
    let base = test_base("suffixed");
    // `e2e-<pid>-x-1` is the family's own name with a clash suffix. Oldest of the
    // KEEP_CAP kept directories once the newcomer lands, it must be the one removed.
    let suffixed = pinned(&base, "e2e-90000-x-1", 0);
    let others: Vec<PathBuf> = (1..KEEP_CAP)
        .map(|index| pinned(&base, &format!("e2e-{}-x", 90_000 + index), index as u64))
        .collect();
    let newcomer = failing_case(&base, "newcomer", false);

    assert!(
        !suffixed.exists(),
        "a suffixed kept directory of the family is counted, and the oldest goes"
    );
    for other in &others {
        assert!(
            other.join(MARKER).is_file(),
            "{} is newer than the one that went",
            other.display()
        );
    }
    assert_eq!(
        kept_names(&base).len(),
        KEEP_CAP,
        "at most {KEEP_CAP} kept directories of a family survive a base"
    );
    assert!(
        newcomer.join(MARKER).is_file(),
        "the newest evidence is kept"
    );
}

#[test]
fn a_tie_on_marker_mtime_is_broken_by_name() {
    let base = test_base("tie");
    // KEEP_CAP + 1 kept directories with one marker mtime, then a newcomer: two
    // are over the cap, and the two smallest names are the oldest.
    let tied: Vec<PathBuf> = (0..=KEEP_CAP)
        .map(|index| pinned(&base, &format!("e2e-{}-tie", 90_000 + index), 0))
        .collect();
    let newcomer = failing_case(&base, "newcomer", false);

    for (index, dir) in tied.iter().enumerate() {
        assert_eq!(
            dir.exists(),
            index >= 2,
            "on an mtime tie the smaller names are older: {} (index {index})",
            dir.display()
        );
    }
    assert!(
        newcomer.join(MARKER).is_file(),
        "the newest evidence is kept"
    );
    assert_eq!(kept_names(&base).len(), KEEP_CAP);
}

#[test]
fn a_marker_write_failure_keeps_the_tree_without_a_marker() {
    let base = test_base("no-marker");
    let mut dir = PathBuf::new();
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let scratch = Scratch::private(&base, "e2e", "no-marker");
        scratch.write(
            "note.txt",
            "the evidence outlives a marker that cannot be written",
        );
        // Read and traverse only: a non-root process cannot create the marker here.
        fs::set_permissions(scratch.path(), Permissions::from_mode(0o555))
            .expect("the read-only mode");
        dir = scratch.path().to_path_buf();
        panic!("the case failed on purpose");
    }));
    assert!(outcome.is_err(), "the case must panic");
    assert!(
        dir.join("note.txt").is_file(),
        "a tree whose marker cannot be written is kept, not removed"
    );
    // Root writes into a `0555` directory, so the marker is created there and this
    // one assert cannot hold; the kept-tree assert above is the part root can see.
    if rustix::process::geteuid().as_raw() != 0 {
        assert!(!dir.join(MARKER).exists(), "no marker was written");
    }
    // Restore the mode, so the base can be emptied by the next run.
    fs::set_permissions(&dir, Permissions::from_mode(0o755)).expect("restore the mode");
}

#[test]
fn a_family_does_not_count_another_familys_kept_directories() {
    let base = test_base("family");
    let others: Vec<PathBuf> = (0..KEEP_CAP + 3)
        .map(|index| {
            pinned(
                &base,
                &format!("e2e-node-{}-app-{index}", 80_000 + index),
                index as u64,
            )
        })
        .collect();
    let mine = failing_case(&base, "mine", false);
    for other in &others {
        assert!(
            other.join(MARKER).is_file(),
            "{} is e2e-node, not e2e: the e2e cap must not remove it",
            other.display()
        );
    }
    assert!(
        mine.join(MARKER).is_file(),
        "the e2e case is kept under its own family"
    );
}

#[test]
fn an_existing_name_gets_a_numeric_suffix_and_is_never_deleted() {
    let base = test_base("clash");
    let taken = base.join(format!("e2e-{}-clash", std::process::id()));
    blastit_testkit::fs::create_dirs(&taken).expect("the taken name");
    fs::write(taken.join("keep.txt"), "a dead run's evidence").expect("the taken file");

    let suffixed = {
        let scratch = Scratch::private(&base, "e2e", "clash");
        assert_eq!(
            scratch.path(),
            base.join(format!("e2e-{}-clash-1", std::process::id())),
            "an existing name gets the first free numeric suffix"
        );
        scratch.path().to_path_buf()
    };
    assert!(
        !suffixed.exists(),
        "a green case removes its suffixed directory"
    );
    assert!(
        taken.join("keep.txt").is_file(),
        "an existing directory is never deleted"
    );
}
