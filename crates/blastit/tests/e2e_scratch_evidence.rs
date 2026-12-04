//! The e2e scratch guard (`tests/common/scratch.rs`), driven through the real
//! `Project` fixture every `blastit dev` case uses: a green case removes its
//! directory, a red case keeps it with its files for CI's flake evidence, and
//! at most `KEEP_CAP` kept directories survive one run.
//!
//! A failing case is a panic, so the panic is what these tests inject: each
//! case runs inside `catch_unwind`, and the unwinding drops its `Project` the
//! way a failed assertion would.

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "common/project.rs"]
mod project;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

use project::Project;
use project::scratch::{KEEP_CAP, MARKER};

/// Above the 16 MiB a kept directory may hold, so the trim must remove it.
const LARGE: usize = 17 << 20;

/// Panics inside a `Project` named `tag` after writing into it, and returns the
/// directory the case had. `large` adds a file over the trim threshold.
fn failing_case(tag: &str, large: bool) -> PathBuf {
    let mut dir = PathBuf::new();
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let project = Project::new(tag);
        project.write("note.txt", "the evidence");
        if large {
            project.write("big.bin", vec![0u8; LARGE]);
        }
        dir = project.dir.clone();
        panic!("the case failed on purpose");
    }));
    assert!(outcome.is_err(), "the case must panic");
    dir
}

/// The directories directly under `root` that carry the kept marker.
fn kept_under(root: &Path) -> usize {
    std::fs::read_dir(root)
        .expect("the scratch root")
        .flatten()
        .filter(|entry| entry.path().join(MARKER).is_file())
        .count()
}

#[test]
fn a_green_case_removes_its_scratch() {
    let dir;
    {
        let project = Project::new("green");
        project.write("note.txt", "gone after a green case");
        dir = project.dir.clone();
    }
    assert!(!dir.exists(), "a normal drop must remove {}", dir.display());
}

/// One test, not two: the kept directories share one per-pid root, and parallel
/// libtest threads would count each other's, so the keep and the cap run in order.
#[test]
fn a_red_case_keeps_its_scratch_and_at_most_the_cap_survive() {
    // One kept case: its files stay, its marker is written, the large file goes.
    let kept = failing_case("red-one", true);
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
    std::fs::remove_dir_all(&kept).expect("remove the kept case");

    // KEEP_CAP + 1 red cases in one root: exactly KEEP_CAP stay.
    let cases: Vec<PathBuf> = (0..=KEEP_CAP)
        .map(|index| failing_case(&format!("cap-{index:02}"), false))
        .collect();
    let root = cases[0].parent().expect("the scratch root").to_path_buf();
    assert_eq!(
        kept_under(&root),
        KEEP_CAP,
        "at most {KEEP_CAP} red cases are kept per root"
    );
    assert!(
        cases[0].join(MARKER).is_file(),
        "the first case is among the kept"
    );
    assert!(
        !cases[KEEP_CAP].exists(),
        "the case past the cap is removed, not kept"
    );
    std::fs::remove_dir_all(&root).expect("remove the scratch root");
}
