//! Production provenance judges **owners** on a pinned path the way it judges
//! modes: every folder on the way to a pinned file, on the path as written and
//! on the real chain of the file a link names, is owned by root or by init's
//! uid, and so is every symbolic link on that way (`ADR-0010` §3, design
//! `R7`/`B2-R5`, #478). A folder owned by an ordinary uid is refused even at
//! mode `0755`, and the refusal names that folder and the `chown` that fixes it.
//!
//! Every verdict is decided on constructed [`Facts`] (`common/provenance_facts.rs`)
//! with foreign owners written as literals (`OTHER`), so no case needs a second
//! uid and none depends on the uid the suite runs as. The walk's shape (nested and
//! chained links, a `..` target) is real: those cases build real links under a
//! private scratch tree, assert the entries `facts_of` returns by path, and then
//! decide the same shape with constructed facts. The real-owner legs (a folder
//! another uid owns on disk, decided by a real boot) are
//! `e2e_prod_provenance.rs`, run by `make e2e-root`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "common/provenance_facts.rs"]
mod provenance_facts;

use std::path::Path;

use blastit::host::{facts_of, protected};
use blastit_sys::pin::PinnedKind;
use provenance_facts::{
    INIT, OTHER, Tree, constructed, euid, file_owned, folder_at, folder_owned, link_at, link_owned,
    writable_folder,
};

/// A folder on a link's path, owned by another uid, is refused by name, and so is
/// the link (#478). Both are named with the `chown` that fixes them.
#[test]
fn a_folder_on_the_link_path_owned_by_another_uid_is_refused_by_name() {
    let tree = Tree::new("blastit-symlinks", "link-path-folder");
    tree.dir("safe", 0o755);
    tree.dir("open/releases/1", 0o755);
    tree.file("open/releases/1/index.php", "<?php", 0o644);
    let link = tree.link(&tree.at("open/releases/1"), "safe/current");
    let real = facts_of(&link).expect("a link to a folder walks");
    assert_eq!(real.file, tree.at("open/releases/1"));
    assert_eq!(real.file_kind, PinnedKind::Folder);
    assert_eq!(link_at(&real, &link), euid());
    assert_eq!(folder_at(&real, &tree.at("safe")), (euid(), false));
    assert_eq!(folder_at(&real, &tree.at("open/releases")), (euid(), false));
    // `safe` and the link in it are another uid's: the link is named, then the folder.
    let mut judged = constructed(
        "/proj/open/releases/1",
        INIT,
        &[
            ("/proj/safe", OTHER, false),
            ("/proj/open", INIT, false),
            ("/proj/open/releases", INIT, false),
        ],
        &[("/proj/safe/current", OTHER)],
    );
    judged.file_kind = PinnedKind::Folder;
    let err = protected(&judged, INIT).expect_err("a folder another uid owns on the link's path");
    assert_eq!(
        err,
        [
            link_owned("/proj/safe/current", OTHER),
            folder_owned("/proj/safe", OTHER)
        ]
        .join(" ")
    );
}

/// A folder on the real chain of a link's target, owned by another uid, is refused
/// by name even when the link's own folder is fine (#478).
#[test]
fn a_folder_on_the_target_chain_owned_by_another_uid_is_refused_by_name() {
    let tree = Tree::new("blastit-symlinks", "target-chain-folder");
    tree.dir("app", 0o755);
    tree.dir("open/releases/1", 0o755);
    tree.file("open/releases/1/index.php", "<?php", 0o644);
    let link = tree.link(&tree.at("open/releases/1"), "app/current");
    let real = facts_of(&link).expect("a link to a folder walks");
    assert_eq!(real.file, tree.at("open/releases/1"));
    assert_eq!(real.owner, euid());
    assert_eq!(link_at(&real, &link), euid());
    assert_eq!(folder_at(&real, &tree.at("open/releases")), (euid(), false));
    // The tree the link names and the folder above it are both another uid's.
    let mut judged = constructed(
        "/proj/open/releases/1",
        OTHER,
        &[
            ("/proj/app", INIT, false),
            ("/proj/open", INIT, false),
            ("/proj/open/releases", OTHER, false),
        ],
        &[("/proj/app/current", INIT)],
    );
    judged.file_kind = PinnedKind::Folder;
    let err = protected(&judged, INIT).expect_err("a target folder another uid owns");
    assert_eq!(
        err,
        [
            folder_owned("/proj/open/releases/1", OTHER),
            folder_owned("/proj/open/releases", OTHER)
        ]
        .join(" ")
    );
}

/// A file a link names is judged as the file it is, by its real path (#478).
#[test]
fn a_file_behind_a_link_is_named_by_its_real_path_and_judged_as_a_file() {
    let tree = Tree::new("blastit-symlinks", "file-behind-link");
    tree.dir("app", 0o755);
    tree.dir("good", 0o755);
    tree.file("good/handler.php", "<?php", 0o644);
    let link = tree.link(&tree.at("good/handler.php"), "app/handler.php");
    let real = facts_of(&link).expect("a link to a file walks");
    assert_eq!(real.file, tree.at("good/handler.php"));
    assert_eq!(real.file_kind, PinnedKind::File);
    assert_eq!(link_at(&real, &link), euid());
    assert_eq!(folder_at(&real, &tree.at("good")), (euid(), false));
    let judged = constructed(
        "/proj/good/handler.php",
        OTHER,
        &[("/proj/app", INIT, false), ("/proj/good", INIT, false)],
        &[("/proj/app/handler.php", INIT)],
    );
    let err = protected(&judged, INIT).expect_err("a file another uid owns is refused as a binary");
    assert_eq!(err, file_owned("/proj/good/handler.php", OTHER));
}

/// A tree another uid owns is named as a folder with its fix (#478).
#[test]
fn a_tree_owned_by_another_uid_is_named_as_a_folder() {
    let tree = Tree::new("blastit-symlinks", "tree-owner");
    let app = tree.dir("app", 0o755);
    let real = facts_of(&app).expect("a folder walks");
    assert_eq!(real.file, app);
    assert_eq!(real.file_kind, PinnedKind::Folder);
    assert_eq!(real.owner, euid());
    let mut judged = constructed("/proj/app", OTHER, &[("/proj", INIT, false)], &[]);
    judged.file_kind = PinnedKind::Folder;
    let err = protected(&judged, INIT).expect_err("a tree another uid owns");
    assert_eq!(err, folder_owned("/proj/app", OTHER));
}

/// Nested links through clean folders are admitted: `safe/current` names
/// `../open/releases/1`, and every folder and link on the way is owned by init's
/// uid (#478).
#[test]
fn nested_links_through_folders_owned_by_init_are_admitted() {
    let tree = Tree::new("blastit-symlinks", "nested-admitted");
    tree.dir("safe", 0o755);
    tree.dir("open/releases/1", 0o755);
    tree.file("open/releases/1/index.php", "<?php", 0o644);
    let link = tree.link(Path::new("../open/releases/1"), "safe/current");
    let real = facts_of(&link).expect("a nested link walks");
    assert_eq!(real.file, tree.at("open/releases/1"));
    assert_eq!(link_at(&real, &link), euid());
    for folder in ["safe", "open", "open/releases"] {
        assert_eq!(
            folder_at(&real, &tree.at(folder)),
            (euid(), false),
            "{folder}"
        );
    }
    let mut judged = constructed(
        "/proj/open/releases/1",
        INIT,
        &[
            ("/proj", INIT, false),
            ("/proj/safe", INIT, false),
            ("/proj/open", INIT, false),
            ("/proj/open/releases", INIT, false),
        ],
        &[("/proj/safe/current", INIT)],
    );
    judged.file_kind = PinnedKind::Folder;
    protected(&judged, INIT).expect("the nested link through folders init owns is admitted");
}

/// A two-hop chain through clean folders is admitted, both links included (#478).
#[test]
fn a_chain_of_links_through_folders_owned_by_init_is_admitted() {
    let tree = Tree::new("blastit-symlinks", "chain-admitted");
    tree.dir("app", 0o755);
    tree.dir("mid", 0o755);
    tree.dir("good", 0o755);
    tree.file("good/handler.php", "<?php", 0o644);
    let hop = tree.link(&tree.at("good/handler.php"), "mid/hop");
    let link = tree.link(&tree.at("mid/hop"), "app/hop1");
    let real = facts_of(&link).expect("a chain of links walks");
    assert_eq!(real.file, tree.at("good/handler.php"));
    assert_eq!(link_at(&real, &link), euid());
    assert_eq!(link_at(&real, &hop), euid());
    assert_eq!(folder_at(&real, &tree.at("mid")), (euid(), false));
    let judged = constructed(
        "/proj/good/handler.php",
        INIT,
        &[
            ("/proj/app", INIT, false),
            ("/proj/mid", INIT, false),
            ("/proj/good", INIT, false),
        ],
        &[("/proj/app/hop1", INIT), ("/proj/mid/hop", 0)],
    );
    protected(&judged, INIT).expect("the two-hop chain is admitted");
}

/// A folder another uid can write is refused by mode, and the owner rule does not
/// loosen that: a `0775` folder on a link's way is refused too (#478).
#[test]
fn a_group_writable_folder_on_a_link_way_is_refused_by_mode() {
    let tree = Tree::new("blastit-symlinks", "group-writable");
    tree.dir("app", 0o755);
    tree.dir("open", 0o775);
    tree.dir("open/sub", 0o755);
    tree.file("open/sub/index.php", "<?php", 0o644);
    let link = tree.link(&tree.at("open/sub"), "app/dist");
    let real = facts_of(&link).expect("a link walks");
    assert_eq!(folder_at(&real, &tree.at("open")), (euid(), true));
    let mut judged = constructed(
        "/proj/open/sub",
        INIT,
        &[("/proj/app", INIT, false), ("/proj/open", INIT, true)],
        &[("/proj/app/dist", INIT)],
    );
    judged.file_kind = PinnedKind::Folder;
    let err = protected(&judged, INIT).expect_err("a group-writable folder on the way is refused");
    assert_eq!(err, writable_folder("/proj/open"));
}

/// #478 adversarial: a link target that climbs out with `..` into a folder another
/// uid owns is refused, naming that folder and its `chown`, although the link's own
/// folder is clean. The `..`s are resolved the way the kernel resolves them, so the
/// folder the target really sits in is the one judged.
#[test]
fn a_link_target_climbing_with_dotdot_into_a_folder_another_uid_owns_is_refused() {
    let tree = Tree::new("blastit-symlinks", "dotdot-foreign");
    tree.dir("deep/safe", 0o755);
    tree.dir("other/x", 0o755);
    tree.file("other/x/index.php", "<?php", 0o644);
    // `deep/safe/current` -> `../../other/x`: two `..` climb to the root, then down.
    let link = tree.link(Path::new("../../other/x"), "deep/safe/current");
    let real = facts_of(&link).expect("a `..` target walks");
    assert_eq!(real.file, tree.at("other/x"));
    assert_eq!(folder_at(&real, &tree.at("other")), (euid(), false));
    assert_eq!(link_at(&real, &link), euid());
    let mut judged = constructed(
        "/proj/other/x",
        OTHER,
        &[
            ("/proj/deep", INIT, false),
            ("/proj/deep/safe", INIT, false),
            ("/proj/other", OTHER, false),
        ],
        &[("/proj/deep/safe/current", INIT)],
    );
    judged.file_kind = PinnedKind::Folder;
    let err = protected(&judged, INIT).expect_err("a `..` target into another uid's folder");
    assert_eq!(
        err,
        [
            folder_owned("/proj/other/x", OTHER),
            folder_owned("/proj/other", OTHER)
        ]
        .join(" ")
    );
}
