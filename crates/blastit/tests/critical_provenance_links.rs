//! Production provenance judges a symbolic link the way it judges the file the
//! link names: every link on a pinned path is owned by root or init's uid, and
//! every directory the path is reached through, the real ancestors of the
//! target included, is not writable by another uid (`ADR-0010` §3, design
//! `R7`/`B2-R5`, #404).
//!
//! Every verdict is decided on constructed [`Facts`] (`common/provenance_facts.rs`),
//! so each owner and mode is a literal and no verdict depends on the host, on the
//! uid the suite runs as, or on `$XDG_RUNTIME_DIR`. The walk's shape (a `..` after
//! a link, a trailing slash, a target's real ancestors, a chain of links) only
//! `facts_of` can show, so those cases stay real files under a private scratch
//! tree: they assert the entries `facts_of` returns, looked up by path, and then
//! decide the same shape with constructed facts. Walk errors (a dangling link, a
//! loop) are real too, and assert only that the path cannot be inspected. The
//! real-owner legs, a link another uid owns on disk, are `e2e_prod_provenance.rs`
//! (`make e2e-root`).
//!
//! The `DT_RUNPATH` cases (a real executable's search path reached through a
//! link) are not here. `check_objects` refuses the binary's own ancestors before it
//! reads the search path, so on a host whose checkout is group-writable (`umask
//! 002`) the search-path verdict is unreachable from a fixture under `target/`.
//! They are real-root legs in `e2e_prod_provenance.rs`, under a root-owned fixture
//! folder, run by `make e2e-root`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "common/provenance_facts.rs"]
mod provenance_facts;

use std::io;
use std::os::unix::fs::chown;
use std::path::{Path, PathBuf};

use blastit::host::{Claim, Provenance, facts_of, plain_is_protected, protected};
use blastit_sys::pin::PinnedKind;
use provenance_facts::{
    INIT, OTHER, Tree, constructed, euid, folder_at, link_at, link_owned, writable_folder,
};

/// The tree decision for `path`, the way a deployment boot asks it for a tree: the
/// one `Provenance` wiring the walk-error cases below go through.
fn trees(path: &Path) -> Result<(), String> {
    Provenance {
        init_uid: INIT,
        objects: Vec::new(),
        trees: vec![Claim::new("the tree", path)],
    }
    .check_trees()
}

#[test]
fn a_plain_protected_tree_is_admitted() {
    let mut tree = constructed("/proj/app", INIT, &[("/proj", INIT, false)], &[]);
    tree.file_kind = PinnedKind::Folder;
    protected(&tree, INIT).expect("a tree init owns is admitted");
    let file = constructed(
        "/proj/app/index.php",
        0,
        &[("/proj", 0, false), ("/proj/app", INIT, false)],
        &[],
    );
    protected(&file, INIT).expect("a file root owns, under folders root or init owns, is admitted");
}

#[test]
fn a_plain_file_in_a_writable_directory_is_refused() {
    let file = constructed(
        "/proj/open/evil.php",
        INIT,
        &[("/proj/open", INIT, true)],
        &[],
    );
    let err = protected(&file, INIT).expect_err("a file in a writable directory");
    assert_eq!(err, writable_folder("/proj/open"));
}

#[test]
fn a_link_owned_by_root_or_init_is_admitted_and_one_owned_by_another_uid_is_refused() {
    let admitted = constructed(
        "/proj/app/index.php",
        INIT,
        &[("/proj/app", INIT, false)],
        &[("/proj/app/dist", 0), ("/proj/app/dist2", INIT)],
    );
    protected(&admitted, INIT).expect("a link root or init owns is admitted");
    let foreign = constructed(
        "/proj/app/index.php",
        INIT,
        &[("/proj/app", INIT, false)],
        &[("/proj/app/dist", OTHER)],
    );
    let err = protected(&foreign, INIT).expect_err("a link another uid owns");
    assert_eq!(err, link_owned("/proj/app/dist", OTHER));
}

#[test]
fn a_directory_link_is_judged_by_the_real_directories_its_target_sits_in() {
    let tree = Tree::new("blastit-links", "dir-link");
    tree.dir("app", 0o755);
    tree.dir("open", 0o777);
    tree.dir("open/sub", 0o755);
    tree.file("open/sub/index.php", "<?php", 0o644);
    let link = tree.link(&tree.at("open/sub"), "app/dist");
    // The walk: the link, then the real folders its target goes through. `open`
    // is one another uid can write; `sub` is the tree the link names.
    let real = facts_of(&link).expect("a link to a folder walks");
    assert_eq!(real.file, tree.at("open/sub"));
    assert_eq!(real.file_kind, PinnedKind::Folder);
    assert_eq!(link_at(&real, &link), euid());
    assert_eq!(folder_at(&real, &tree.at("open")), (euid(), true));
    assert_eq!(folder_at(&real, &tree.at("app")), (euid(), false));
    // The same shape, decided: the writable `open` is refused, by name.
    let mut tree_facts = constructed(
        "/proj/open/sub",
        INIT,
        &[("/proj/app", INIT, false), ("/proj/open", INIT, true)],
        &[("/proj/app/dist", INIT)],
    );
    tree_facts.file_kind = PinnedKind::Folder;
    let err = protected(&tree_facts, INIT).expect_err("a directory link into a writable directory");
    assert_eq!(err, writable_folder("/proj/open"));
    // And the file reached through the link is refused by the same folder.
    let file = constructed(
        "/proj/open/sub/index.php",
        INIT,
        &[
            ("/proj/app", INIT, false),
            ("/proj/open", INIT, true),
            ("/proj/open/sub", INIT, false),
        ],
        &[("/proj/app/dist", INIT)],
    );
    let err = protected(&file, INIT).expect_err("a file reached through the refused link");
    assert_eq!(err, writable_folder("/proj/open"));
}

#[test]
fn a_directory_link_reached_through_dotdot_is_judged_where_the_dotdot_lands() {
    let tree = Tree::new("blastit-links", "dotdot");
    tree.dir("app", 0o755);
    tree.dir("open", 0o777);
    tree.dir("open/sub", 0o755);
    tree.file("open/index.php", "<?php", 0o644);
    let link = tree.link(&tree.at("open/sub"), "app/dist");
    // `dist` leads into `open/sub`, so `..` lands in the writable `open`.
    let through = tree.at("app/dist/../index.php");
    let real = facts_of(&through).expect("a `..` after a link walks");
    assert_eq!(real.file, tree.at("open/index.php"));
    assert_eq!(folder_at(&real, &tree.at("open")), (euid(), true));
    assert_eq!(folder_at(&real, &tree.at("open/sub")), (euid(), false));
    assert_eq!(link_at(&real, &link), euid());
    let judged = constructed(
        "/proj/open/index.php",
        INIT,
        &[
            ("/proj/app", INIT, false),
            ("/proj/open/sub", INIT, false),
            ("/proj/open", INIT, true),
        ],
        &[("/proj/app/dist", INIT)],
    );
    let err = protected(&judged, INIT).expect_err("a `..` after a link lands in a writable folder");
    assert_eq!(err, writable_folder("/proj/open"));
}

#[test]
fn a_directory_link_named_with_a_trailing_slash_is_judged_like_the_link() {
    let tree = Tree::new("blastit-links", "trailing-slash");
    tree.dir("app", 0o755);
    tree.dir("open", 0o777);
    tree.dir("open/sub", 0o755);
    let link = tree.link(&tree.at("open/sub"), "app/dist");
    let named = PathBuf::from(format!("{}/", link.display()));
    let real = facts_of(&named).expect("a trailing slash walks");
    assert_eq!(real.file, tree.at("open/sub"));
    assert_eq!(real.file_kind, PinnedKind::Folder);
    assert_eq!(link_at(&real, &link), euid());
    let mut judged = constructed(
        "/proj/open/sub",
        INIT,
        &[("/proj/app", INIT, false), ("/proj/open", INIT, true)],
        &[("/proj/app/dist", INIT)],
    );
    judged.file_kind = PinnedKind::Folder;
    let err = protected(&judged, INIT).expect_err("a trailing slash must not change the verdict");
    assert_eq!(err, writable_folder("/proj/open"));
}

#[test]
fn a_file_link_is_judged_by_the_directory_its_target_sits_in() {
    let tree = Tree::new("blastit-links", "file-link");
    tree.dir("app", 0o755);
    tree.dir("open", 0o777);
    tree.file("open/evil.php", "<?php", 0o644);
    let link = tree.link(&tree.at("open/evil.php"), "app/handler.php");
    let real = facts_of(&link).expect("a link to a file walks");
    assert_eq!(real.file, tree.at("open/evil.php"));
    assert_eq!(real.file_kind, PinnedKind::File);
    assert!(!real.writable_by_others, "the file itself is 0644");
    assert_eq!(folder_at(&real, &tree.at("open")), (euid(), true));
    assert_eq!(link_at(&real, &link), euid());
    let judged = constructed(
        "/proj/open/evil.php",
        INIT,
        &[("/proj/app", INIT, false), ("/proj/open", INIT, true)],
        &[("/proj/app/handler.php", INIT)],
    );
    let err = protected(&judged, INIT).expect_err("a file link into a writable directory");
    assert_eq!(err, writable_folder("/proj/open"));
}

#[test]
fn a_link_in_a_writable_directory_to_a_protected_file_is_refused_as_written() {
    let tree = Tree::new("blastit-links", "link-as-written");
    tree.dir("app", 0o755);
    tree.dir("open", 0o777);
    tree.file("app/index.php", "<?php", 0o644);
    // The link itself sits where another uid can replace it.
    let link = tree.link(&tree.at("app/index.php"), "open/link.php");
    let real = facts_of(&link).expect("a link walks");
    assert_eq!(real.file, tree.at("app/index.php"));
    assert_eq!(link_at(&real, &link), euid());
    assert_eq!(folder_at(&real, &tree.at("open")), (euid(), true));
    assert_eq!(folder_at(&real, &tree.at("app")), (euid(), false));
    let judged = constructed(
        "/proj/app/index.php",
        INIT,
        &[("/proj/app", INIT, false), ("/proj/open", INIT, true)],
        &[("/proj/open/link.php", INIT)],
    );
    let err = protected(&judged, INIT).expect_err("a link another uid can replace is refused");
    assert_eq!(err, writable_folder("/proj/open"));
}

#[test]
fn a_link_to_a_file_in_a_protected_directory_is_admitted() {
    let judged = constructed(
        "/proj/good/handler.php",
        INIT,
        &[("/proj/app", INIT, false), ("/proj/good", INIT, false)],
        &[("/proj/app/handler.php", INIT)],
    );
    protected(&judged, INIT).expect("a link to a protected file is admitted");
    let root_owned = constructed(
        "/proj/good/handler.php",
        0,
        &[("/proj/app", 0, false), ("/proj/good", 0, false)],
        &[("/proj/app/handler.php", 0)],
    );
    protected(&root_owned, INIT).expect("a root-owned link to a root-owned file is admitted");
}

#[test]
fn a_chain_of_two_links_through_a_writable_directory_is_refused() {
    let tree = Tree::new("blastit-links", "chain");
    // `app/hop1` -> `mid/hop` -> `good/handler.php`. Both links are owned by this
    // uid and the target is protected, but the middle hop lives in a directory
    // another uid can write, so it can replace `mid/hop`.
    tree.dir("app", 0o755);
    tree.dir("good", 0o755);
    tree.dir("mid", 0o777);
    tree.file("good/handler.php", "<?php", 0o644);
    let hop = tree.link(&tree.at("good/handler.php"), "mid/hop");
    let link = tree.link(&tree.at("mid/hop"), "app/hop1");
    let real = facts_of(&link).expect("a chain of links walks");
    assert_eq!(real.file, tree.at("good/handler.php"));
    assert_eq!(link_at(&real, &link), euid());
    assert_eq!(link_at(&real, &hop), euid());
    assert_eq!(folder_at(&real, &tree.at("mid")), (euid(), true));
    assert_eq!(folder_at(&real, &tree.at("good")), (euid(), false));
    let judged = constructed(
        "/proj/good/handler.php",
        INIT,
        &[
            ("/proj/app", INIT, false),
            ("/proj/mid", INIT, true),
            ("/proj/good", INIT, false),
        ],
        &[("/proj/app/hop1", INIT), ("/proj/mid/hop", INIT)],
    );
    let err =
        protected(&judged, INIT).expect_err("a link whose middle hop is in a writable folder");
    assert_eq!(err, writable_folder("/proj/mid"));
}

#[test]
fn a_dangling_link_is_an_error_not_a_verdict() {
    let tree = Tree::new("blastit-links", "dangling");
    tree.dir("app", 0o755);
    let link = tree.link(&tree.at("nowhere"), "app/dangling");
    let err = trees(&link).expect_err("a link that names nothing cannot be inspected");
    assert!(err.contains("cannot be inspected"), "{err}");
    let err = plain_is_protected(&link, INIT).expect_err("the same link, judged as a binary");
    assert!(err.contains("cannot be inspected"), "{err}");
    let walk = facts_of(&link).expect_err("the walk names no file");
    assert_ne!(walk.kind(), io::ErrorKind::NotFound, "{walk}");
}

#[test]
fn a_missing_name_through_a_link_is_not_found_and_a_dangling_link_is_not() {
    let tree = Tree::new("blastit-links", "missing-kinds");
    tree.dir("app", 0o755);
    tree.dir("good", 0o755);
    tree.link(&tree.at("good"), "app/link");
    tree.link(&tree.at("nowhere"), "app/dangling");
    // The link resolved to an existing folder, and `lib` is not there yet: the
    // nearest existing folder is the one to judge, so this is `NotFound`.
    let missing = facts_of(&tree.at("app/link/lib")).expect_err("`lib` is not there");
    assert_eq!(missing.kind(), io::ErrorKind::NotFound, "{missing}");
    // The link itself names nothing: an error that is not `NotFound`, so no
    // caller can read it as "nothing there yet".
    let dangling = facts_of(&tree.at("app/dangling/lib")).expect_err("the link names nothing");
    assert_ne!(dangling.kind(), io::ErrorKind::NotFound, "{dangling}");
}

#[test]
fn a_symlink_loop_is_an_error_not_a_verdict_or_a_hang() {
    let tree = Tree::new("blastit-links", "loop");
    tree.dir("app", 0o755);
    let link = tree.link(&tree.at("app/loop"), "app/loop");
    let err = trees(&link).expect_err("a link that names itself cannot be inspected");
    assert!(err.contains("cannot be inspected"), "{err}");
}

#[test]
fn an_object_link_is_judged_by_the_directory_its_target_sits_in() {
    let good = constructed(
        "/proj/bin/true",
        INIT,
        &[("/proj/bin", INIT, false)],
        &[("/proj/app/ok-true", INIT)],
    );
    protected(&good, INIT).expect("a link to a binary in a protected directory is admitted");
    let bad = constructed(
        "/proj/open/true",
        INIT,
        &[("/proj/open", INIT, true)],
        &[("/proj/app/bad-true", INIT)],
    );
    let err = protected(&bad, INIT).expect_err("a link to a binary in a writable directory");
    assert_eq!(err, writable_folder("/proj/open"));
}

/// The `BLASTIT_EXEC=` refusal `plain_is_protected` gives a file another uid owns,
/// as one real file in a private scratch tree. The file's own owner clause refuses
/// it on any host, so the test asserts the prefix and that clause, never the whole
/// sentence: a host's ancestors can add clauses. A root run owns the file as `OTHER`,
/// because root's own files are admitted by the owner rule; an ordinary run owns it
/// as itself, and judges it for a uid that is not its owner.
#[test]
fn a_plain_exec_file_owned_by_another_uid_is_refused_by_its_own_owner_clause() {
    let tree = Tree::new("blastit-links", "exec-owner");
    tree.dir("bin", 0o755);
    let file = tree.file("bin/true", "#!/bin/sh\n", 0o755);
    let (owner, init) = if euid() == 0 {
        chown(&file, Some(OTHER), None).expect("a file owned by another uid");
        (OTHER, INIT)
    } else {
        (euid(), euid() + 1)
    };
    let err = plain_is_protected(&file, init).expect_err("a file another uid owns is refused");
    assert!(err.starts_with("BLASTIT_EXEC="), "{err}");
    let own = format!(
        "{path} is a file owned by uid {owner}; only root or init's uid ({init}) may own it. \
         Fix: chown root {path}.",
        path = file.display()
    );
    assert!(err.contains(&own), "{err}");
}
