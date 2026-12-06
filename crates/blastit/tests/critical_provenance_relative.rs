//! A relative path is judged through its working directory, the way the kernel
//! resolves it: every folder on the working directory's chain is on the path's
//! way, so an owner or a mode there decides the path (#478).
//!
//! The walk is real: the working directory is a private scratch tree under
//! `CARGO_TARGET_TMPDIR`, `facts_of` is read from a relative path inside it, and
//! the folders it returns are looked up by path. The verdict is then decided on
//! constructed facts with the same chain (`common/provenance_facts.rs`), so the
//! refusal names the working directory whichever uid runs the suite.
//! `set_current_dir` is process-global, so this binary holds the one test that
//! changes the working directory.

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "common/provenance_facts.rs"]
mod provenance_facts;

use std::path::Path;

use blastit::host::{facts_of, protected};
use provenance_facts::{INIT, OTHER, Tree, constructed, euid, folder_at, folder_owned};

#[test]
fn a_relative_path_is_judged_through_every_folder_of_its_working_directory() {
    let tree = Tree::new("blastit-relative", "cwd-chain");
    let open = tree.dir("open", 0o755);
    let app = tree.dir("open/app", 0o755);
    let handler = tree.file("open/app/handler.php", "<?php", 0o644);

    let original = std::env::current_dir().expect("the working directory");
    std::env::set_current_dir(&app).expect("enter the working directory");
    let walked = facts_of(Path::new("handler.php"));
    std::env::set_current_dir(&original).expect("leave the working directory");

    // The walk: every folder of the working directory's chain is entered, and the
    // file the relative path names is the handler in it.
    let real = walked.expect("a relative path walks");
    assert_eq!(real.file, handler);
    for folder in [&tree.root, &open, &app] {
        assert_eq!(
            folder_at(&real, folder),
            (euid(), false),
            "{}",
            folder.display()
        );
    }

    // The same chain, decided: `app`, the working directory, is another uid's.
    let refused = constructed(
        "/proj/open/app/handler.php",
        INIT,
        &[
            ("/proj", INIT, false),
            ("/proj/open", INIT, false),
            ("/proj/open/app", OTHER, false),
        ],
        &[],
    );
    let err =
        protected(&refused, INIT).expect_err("a folder of the working directory another uid owns");
    assert_eq!(err, folder_owned("/proj/open/app", OTHER));

    // And the same relative path, with every folder init's, is admitted.
    let admitted = constructed(
        "/proj/open/app/handler.php",
        INIT,
        &[
            ("/proj", INIT, false),
            ("/proj/open", INIT, false),
            ("/proj/open/app", INIT, false),
        ],
        &[],
    );
    protected(&admitted, INIT).expect("the same relative path, decided for init, is admitted");
}
