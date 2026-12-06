//! Production provenance judges **owners** on a pinned path the way it judges
//! modes: every folder on the way to a pinned file, on the path as written and
//! on the real chain of the file a link names, is owned by root or by init's
//! uid, and so is every symbolic link on that way (`ADR-0010` §3, design
//! `R7`/`B2-R5`, #478). A folder owned by an ordinary uid is refused even at
//! mode `0755`, and the refusal names that folder and the `chown` that fixes it.
//!
//! An ordinary process cannot give a file to another uid, so the refusal cases
//! name a **foreign** init uid instead: every file, link and folder this suite
//! makes is then owned by somebody else. The message is what is under test, so
//! each case asserts the clause that names the path it built. The admitted
//! cases use the process's own uid as init, so every owner is one the rule
//! accepts. The root-owned legs (a real folder chowned to another uid) are
//! `e2e_prod_refusals.rs`'s `make e2e-root` legs.
//!
//! Every fixture is a real file, folder or link under a folder only this uid
//! can write, removed on drop. A host with no such folder fails the suite,
//! naming the variable to fix: a suite that cannot build its fixtures proves
//! nothing. Run as root this suite cannot be foreign to root, so it refuses to
//! run at all and names the root legs.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use blastit::host::{Claim, Provenance, facts_of, plain_is_protected, protected};
use blastit_testkit::scratch::Scratch;

/// The uid this process runs as: the owner of every fixture, and the init uid
/// an admitted case is decided for.
fn euid() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// An init uid that makes every fixture of this process foreign (#478).
///
/// Root owns its own fixtures, so the trick needs an ordinary uid; the suite
/// says so instead of passing with nothing foreign in it.
fn foreign_init() -> u32 {
    assert_ne!(
        euid(),
        0,
        "critical_provenance_symlink decides foreign owners by naming an init uid that is not \
         the owner of its fixtures, which needs an ordinary uid; as root, run the uid-0 legs in \
         e2e_prod_refusals with `make e2e-root` instead"
    );
    euid() + 1
}

/// A directory that `protected` admits for this uid, with every fixture under
/// it. The scratch root is removed when a case passes and kept for evidence
/// when it fails (ADR-0019).
struct Root {
    scratch: Scratch,
}

impl Root {
    /// The first candidate base whose own path passes the owner and mode rule,
    /// or `None` when none does.
    fn protected(tag: &str) -> Option<Self> {
        let bases = [
            std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from),
            Some(PathBuf::from(env!("CARGO_TARGET_TMPDIR"))),
        ];
        bases.into_iter().flatten().find_map(|base| {
            blastit_testkit::fs::create_dirs(&base).ok()?;
            let scratch = Scratch::shared(&base, "blastit-symlinks", tag);
            fs::set_permissions(scratch.path(), fs::Permissions::from_mode(0o755)).ok()?;
            let admitted =
                facts_of(scratch.path()).is_ok_and(|facts| protected(&facts, euid()).is_ok());
            admitted.then_some(Self { scratch })
        })
    }

    /// The absolute path of `relative` under the root, as written.
    fn at(&self, relative: &str) -> PathBuf {
        self.scratch.path().join(relative)
    }

    /// The path of `relative` with every link above its name resolved, the
    /// spelling a refusal uses for a folder or a link it names: the real parent,
    /// then the name as written.
    fn named(&self, relative: &str) -> String {
        let path = self.at(relative);
        let parent = fs::canonicalize(path.parent().expect("a parent")).expect("a real parent");
        parent
            .join(path.file_name().expect("a name"))
            .display()
            .to_string()
    }

    /// A directory with exactly `mode` (the umask does not apply to `chmod`).
    fn dir(&self, relative: &str, mode: u32) -> PathBuf {
        let path = self.at(relative);
        blastit_testkit::fs::create_dirs(&path).expect("a fixture directory");
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).expect("a fixture mode");
        path
    }

    /// A file with `contents` and exactly `mode`; its parent exists already.
    fn file(&self, relative: &str, contents: &str, mode: u32) -> PathBuf {
        let path = self.at(relative);
        fs::write(&path, contents).expect("a fixture file");
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).expect("a fixture mode");
        path
    }

    /// A symbolic link at `relative` naming `target`, which need not exist.
    fn link(&self, target: &Path, relative: &str) -> PathBuf {
        let path = self.at(relative);
        symlink(target, &path).expect("a fixture link");
        path
    }
}

/// The fixture root. Panics, naming the variable to fix, when neither candidate
/// is a directory no other uid can write.
fn fixture_root(tag: &str) -> Root {
    Root::protected(tag).unwrap_or_else(|| {
        panic!(
            "no fixture directory this suite can use is one no other uid can write: \
             $XDG_RUNTIME_DIR and the cargo target temporary directory were both refused. \
             Make $XDG_RUNTIME_DIR (a systemd user session sets it to /run/user/<uid>) a \
             directory owned by uid {} with no group or other write bit, under parents that \
             are not writable by others, and rerun",
            euid()
        )
    })
}

/// The tree decision for `path`, decided for `init_uid`.
fn tree_for(init_uid: u32, path: &Path) -> Result<(), String> {
    Provenance {
        init_uid,
        objects: Vec::new(),
        trees: vec![Claim::new("the tree", path)],
    }
    .check_trees()
}

/// A folder on a link's path, owned by another uid, is refused by name, and so
/// is the link (#478). Both are named with the `chown` that fixes them.
#[test]
fn a_folder_on_the_link_path_owned_by_another_uid_is_refused_by_name() {
    let root = fixture_root("link-path-folder");
    root.dir("safe", 0o755);
    root.dir("open/releases/1", 0o755);
    root.file("open/releases/1/index.php", "<?php", 0o644);
    let link = root.link(&root.at("open/releases/1"), "safe/current");
    let err = tree_for(foreign_init(), &link).expect_err("a folder another uid owns is refused");
    let owner = euid();
    assert!(
        err.contains(&format!(
            "{} is a folder owned by uid {owner}; only root or init's uid ({}) may own it. Fix: \
             chown root {}.",
            root.named("safe"),
            foreign_init(),
            root.named("safe")
        )),
        "the folder on the link's path is named with its fix: {err}"
    );
    assert!(
        err.contains(&format!(
            "{} is a symbolic link owned by uid {owner}; only root or init's uid ({}) may own it. \
             Fix: chown -h root {}.",
            root.named("safe/current"),
            foreign_init(),
            root.named("safe/current")
        )),
        "the link is named with `chown -h`: {err}"
    );
}

/// A folder on the real chain of a link's target, owned by another uid, is
/// refused by name even when the link's own folder is fine (#478).
#[test]
fn a_folder_on_the_target_chain_owned_by_another_uid_is_refused_by_name() {
    let root = fixture_root("target-chain-folder");
    root.dir("app", 0o755);
    root.dir("open/releases/1", 0o755);
    root.file("open/releases/1/index.php", "<?php", 0o644);
    let link = root.link(&root.at("open/releases/1"), "app/current");
    let err = tree_for(foreign_init(), &link).expect_err("a target folder another uid owns");
    let owner = euid();
    assert!(
        err.contains(&format!(
            "{} is a folder owned by uid {owner}; only root or init's uid ({}) may own it. Fix: \
             chown root {}.",
            root.named("open/releases"),
            foreign_init(),
            root.named("open/releases")
        )),
        "the folder above the link's target is named with its fix: {err}"
    );
    assert!(
        err.contains(&format!(
            "{} is a folder owned by uid {owner}",
            root.named("open/releases/1")
        )),
        "the tree the link names is judged as a folder too: {err}"
    );
}

/// A file a link names is judged as the file it is, by its real path (#478).
#[test]
fn a_file_behind_a_link_is_named_by_its_real_path_and_judged_as_a_file() {
    let root = fixture_root("file-behind-link");
    root.dir("app", 0o755);
    root.dir("good", 0o755);
    root.file("good/handler.php", "<?php", 0o644);
    let link = root.link(&root.at("good/handler.php"), "app/handler.php");
    let err = plain_is_protected(&link, foreign_init())
        .expect_err("a file another uid owns is refused as a binary too");
    assert!(
        err.contains(&format!(
            "{} is a file owned by uid {}",
            root.named("good/handler.php"),
            euid()
        )) && err.contains(&format!("chown root {}", root.named("good/handler.php"))),
        "the real file is named with its fix: {err}"
    );
}

/// A tree another uid owns is named as a folder with its fix (#478).
#[test]
fn a_tree_owned_by_another_uid_is_named_as_a_folder() {
    let root = fixture_root("tree-owner");
    root.dir("app", 0o755);
    let err = tree_for(foreign_init(), &root.at("app")).expect_err("a tree another uid owns");
    assert!(
        err.contains(&format!(
            "{} is a folder owned by uid {}",
            root.named("app"),
            euid()
        )) && err.contains(&format!("chown root {}", root.named("app"))),
        "the tree is named as a folder with its fix: {err}"
    );
}

/// Nested links through clean folders are admitted: `safe/current` names
/// `../open/releases/1`, and every folder and link on the way is owned by this
/// uid, which is init's uid here (#478).
#[test]
fn nested_links_through_folders_owned_by_init_are_admitted() {
    let root = fixture_root("nested-admitted");
    root.dir("safe", 0o755);
    root.dir("open/releases/1", 0o755);
    root.file("open/releases/1/index.php", "<?php", 0o644);
    root.link(Path::new("../open/releases/1"), "safe/current");
    tree_for(euid(), &root.at("safe/current")).expect("the nested link is admitted");
    plain_is_protected(&root.at("safe/current/index.php"), euid())
        .expect("a file reached through the nested link is admitted");
}

/// A two-hop chain through clean folders is admitted, both links included (#478).
#[test]
fn a_chain_of_links_through_folders_owned_by_init_is_admitted() {
    let root = fixture_root("chain-admitted");
    root.dir("app", 0o755);
    root.dir("mid", 0o755);
    root.dir("good", 0o755);
    root.file("good/handler.php", "<?php", 0o644);
    root.link(&root.at("good/handler.php"), "mid/hop");
    root.link(&root.at("mid/hop"), "app/hop1");
    tree_for(euid(), &root.at("app/hop1")).expect("the two-hop chain is admitted");
}

/// A folder another uid can write is refused by mode, and the owner rule does
/// not loosen that: a `0775` folder on a link's way is refused too (#478).
#[test]
fn a_group_writable_folder_on_a_link_way_is_refused_by_mode() {
    let root = fixture_root("group-writable");
    root.dir("app", 0o755);
    root.dir("open", 0o775);
    root.dir("open/sub", 0o755);
    root.file("open/sub/index.php", "<?php", 0o644);
    root.link(&root.at("open/sub"), "app/dist");
    let err = tree_for(euid(), &root.at("app/dist"))
        .expect_err("a group-writable folder on the way is refused");
    assert!(
        err.contains(&format!(
            "{} is group- or other-writable (a temporary folder such as /tmp is the usual one). \
             Fix: chmod go-w {}.",
            root.named("open"),
            root.named("open")
        )),
        "the writable folder is named with its chmod fix: {err}"
    );
}

/// #478 adversarial: a link target that climbs out with `..` into a folder another
/// uid owns is refused, naming that folder and its `chown`, although the link's
/// own folder is clean. The `..`s are resolved the way the kernel resolves them,
/// so the folder the target really sits in is the one judged.
#[test]
fn a_link_target_climbing_with_dotdot_into_a_folder_another_uid_owns_is_refused() {
    let root = fixture_root("dotdot-foreign");
    root.dir("deep/safe", 0o755);
    root.dir("other/x", 0o755);
    root.file("other/x/index.php", "<?php", 0o644);
    // `deep/safe/current` -> `../../other/x`: two `..` climb to the root, then down.
    let link = root.link(Path::new("../../other/x"), "deep/safe/current");
    let err = tree_for(foreign_init(), &link).expect_err("a `..` target into another uid's folder");
    assert!(
        err.contains(&format!(
            "{} is a folder owned by uid {}; only root or init's uid ({}) may own it. Fix: \
             chown root {}.",
            root.named("other"),
            euid(),
            foreign_init(),
            root.named("other")
        )),
        "the folder the `..` target lands in is named with its fix: {err}"
    );
    assert!(
        err.contains(&format!(
            "{} is a folder owned by uid {}; only root or init's uid ({}) may own it. Fix: \
             chown root {}.",
            root.named("other/x"),
            euid(),
            foreign_init(),
            root.named("other/x")
        )),
        "the tree the target names is judged as a folder too: {err}"
    );
}
