//! Production provenance judges a symbolic link the way it judges the file the
//! link names: every link on a pinned path is owned by root or init's uid, and
//! every directory the path is reached through, the real ancestors of the
//! target included, is not writable by another uid (`ADR-0010` §3, design
//! `R7`/`B2-R5`, #404).
//!
//! Each fixture is a real file, directory or link under a directory only this
//! uid can write, so the lexical ancestors of every path pass, and a refusal can
//! only come from a link or from a directory the link leads through. Every
//! fixture is removed on drop. A host with no such directory fails the suite,
//! naming the variable to fix: a suite that cannot build its fixtures proves
//! nothing.
//!
//! This is the provenance decision itself (the tier of the existing `critical_*`
//! provenance legs), driven through `Provenance` and `plain_is_protected`. The
//! deployment boot that reaches it is root-only, so there is no unprivileged
//! end-to-end twin.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::io;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use blastit::host::{Claim, Provenance, facts_of, plain_is_protected};

/// The uid this process runs as: the owner of every fixture, and the init uid
/// the decision is made for, so the owner clause admits the fixtures.
fn euid() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// A directory that `protected` admits for this uid, with every fixture under
/// it. Removed on drop.
struct Root {
    path: PathBuf,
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
            let root = Self {
                path: base.join(format!("blastit-links-{}-{tag}", std::process::id())),
            };
            let _ = fs::remove_dir_all(&root.path);
            fs::create_dir_all(&root.path).ok()?;
            fs::set_permissions(&root.path, fs::Permissions::from_mode(0o755)).ok()?;
            let admitted = facts_of(&root.path)
                .is_ok_and(|facts| blastit::host::protected(&facts, euid()).is_ok());
            admitted.then_some(root)
        })
    }

    /// The absolute path of `relative` under the root.
    fn at(&self, relative: &str) -> PathBuf {
        self.path.join(relative)
    }

    /// A directory with exactly `mode` (the umask does not apply to `chmod`).
    /// Its parents must be created first, with the modes they need.
    fn dir(&self, relative: &str, mode: u32) -> PathBuf {
        let path = self.at(relative);
        fs::create_dir_all(&path).expect("a fixture directory");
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

impl Drop for Root {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// The fixture root. Panics, naming the variable to fix, when neither candidate
/// is a directory no other uid can write: a silent skip would leave the suite
/// with nothing to witness.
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

/// The tree decision for `path`, the way a deployment boot asks it.
fn trees(path: &Path) -> Result<(), String> {
    Provenance {
        init_uid: euid(),
        objects: Vec::new(),
        trees: vec![Claim::new("the tree", path)],
    }
    .check_trees()
}

/// The object decision for `path`, the way a deployment boot asks it.
fn objects(path: &Path) -> Result<(), String> {
    Provenance {
        init_uid: euid(),
        objects: vec![Claim::new("the binary", path)],
        trees: Vec::new(),
    }
    .check_objects()
}

#[test]
fn a_plain_protected_tree_is_admitted() {
    let root = fixture_root("plain-admitted");
    root.dir("app", 0o755);
    let file = root.file("app/index.php", "<?php", 0o644);
    trees(&root.at("app")).expect("a protected tree is admitted");
    plain_is_protected(&file, euid()).expect("a protected file is admitted");
}

#[test]
fn a_plain_file_in_a_writable_directory_is_refused() {
    let root = fixture_root("plain-refused");
    root.dir("app", 0o755);
    root.dir("open", 0o777);
    let file = root.file("open/evil.php", "<?php", 0o644);
    let err = plain_is_protected(&file, euid()).expect_err("a file in a writable directory");
    assert!(err.contains("group- or other-writable"), "{err}");
}

#[test]
fn a_directory_link_is_judged_by_the_real_directories_its_target_sits_in() {
    let root = fixture_root("dir-link");
    // `app` and the root are protected; the target's real ancestor `open` is
    // writable, so the link leads another uid into a directory it can change.
    root.dir("app", 0o755);
    root.dir("open", 0o777);
    root.dir("open/sub", 0o755);
    root.file("open/sub/index.php", "<?php", 0o644);
    let link = root.link(&root.at("open/sub"), "app/dist");
    let err = trees(&link).expect_err("a directory link into a writable directory is refused");
    assert!(err.contains("group- or other-writable"), "{err}");
    assert!(err.contains(&link.display().to_string()), "{err}");
    plain_is_protected(&root.at("app/dist/index.php"), euid())
        .expect_err("a file reached through the refused link is refused too");
}

#[test]
fn a_directory_link_reached_through_dotdot_is_judged_where_the_dotdot_lands() {
    let root = fixture_root("dotdot");
    root.dir("app", 0o755);
    root.dir("open", 0o777);
    root.dir("open/sub", 0o755);
    root.file("open/index.php", "<?php", 0o644);
    root.link(&root.at("open/sub"), "app/dist");
    // `dist` leads into `open/sub`, so `..` lands in the writable `open`.
    let through = root.at("app/dist/../index.php");
    let err = trees(&through).expect_err("a `..` after a link lands in a writable directory");
    assert!(err.contains("group- or other-writable"), "{err}");
}

#[test]
fn a_directory_link_named_with_a_trailing_slash_is_judged_like_the_link() {
    let root = fixture_root("trailing-slash");
    root.dir("app", 0o755);
    root.dir("open", 0o777);
    root.dir("open/sub", 0o755);
    root.link(&root.at("open/sub"), "app/dist");
    let named = PathBuf::from(format!("{}/", root.at("app/dist").display()));
    let err = trees(&named).expect_err("a trailing slash must not change the verdict");
    assert!(err.contains("group- or other-writable"), "{err}");
}

#[test]
fn a_file_link_is_judged_by_the_directory_its_target_sits_in() {
    let root = fixture_root("file-link");
    root.dir("app", 0o755);
    root.dir("open", 0o777);
    root.file("open/evil.php", "<?php", 0o644);
    let link = root.link(&root.at("open/evil.php"), "app/handler.php");
    let err = trees(&link).expect_err("a file link into a writable directory is refused");
    assert!(err.contains("group- or other-writable"), "{err}");
    let err = plain_is_protected(&link, euid()).expect_err("the same link, judged as a binary");
    assert!(err.contains("group- or other-writable"), "{err}");
}

#[test]
fn a_link_in_a_writable_directory_to_a_protected_file_is_refused_as_written() {
    let root = fixture_root("link-as-written");
    root.dir("app", 0o755);
    root.dir("open", 0o777);
    root.file("app/index.php", "<?php", 0o644);
    // The link itself sits where another uid can replace it.
    let link = root.link(&root.at("app/index.php"), "open/link.php");
    let err = trees(&link).expect_err("a link another uid can replace is refused");
    assert!(err.contains("group- or other-writable"), "{err}");
    plain_is_protected(&link, euid()).expect_err("the same link, judged as a binary");
}

#[test]
fn a_link_to_a_file_in_a_protected_directory_is_admitted() {
    let root = fixture_root("link-admitted");
    root.dir("app", 0o755);
    root.dir("good", 0o755);
    root.file("good/handler.php", "<?php", 0o644);
    let link = root.link(&root.at("good/handler.php"), "app/handler.php");
    trees(&link).expect("a link to a protected file is admitted");
    plain_is_protected(&link, euid()).expect("the same link, judged as a binary, is admitted");
}

#[test]
fn a_chain_of_two_links_through_a_writable_directory_is_refused() {
    let root = fixture_root("chain");
    // `app/hop1` -> `mid/hop` -> `good/handler.php`. Both links are owned by
    // this uid and the target is protected, but the middle hop lives in a
    // directory another uid can write, so it can replace `mid/hop`.
    root.dir("app", 0o755);
    root.dir("good", 0o755);
    root.dir("mid", 0o777);
    root.file("good/handler.php", "<?php", 0o644);
    root.link(&root.at("good/handler.php"), "mid/hop");
    let link = root.link(&root.at("mid/hop"), "app/hop1");
    let err = trees(&link).expect_err("a link whose middle hop is in a writable directory");
    assert!(err.contains("group- or other-writable"), "{err}");
}

#[test]
fn a_dangling_link_is_an_error_not_a_verdict() {
    let root = fixture_root("dangling");
    root.dir("app", 0o755);
    let link = root.link(&root.at("nowhere"), "app/dangling");
    let err = trees(&link).expect_err("a link that names nothing cannot be inspected");
    assert!(err.contains("cannot be inspected"), "{err}");
    let err = plain_is_protected(&link, euid()).expect_err("the same link, judged as a binary");
    assert!(err.contains("cannot be inspected"), "{err}");
}

#[test]
fn a_missing_name_through_a_link_is_not_found_and_a_dangling_link_is_not() {
    let root = fixture_root("missing-kinds");
    root.dir("app", 0o755);
    root.dir("good", 0o755);
    root.link(&root.at("good"), "app/link");
    root.link(&root.at("nowhere"), "app/dangling");
    // The link resolved to an existing directory, and `lib` is not there yet:
    // the nearest existing directory is the one to judge, so this is `NotFound`.
    let missing = facts_of(&root.at("app/link/lib")).expect_err("`lib` is not there");
    assert_eq!(missing.kind(), io::ErrorKind::NotFound, "{missing}");
    // The link itself names nothing: an error that is not `NotFound`, so no
    // caller can read it as "nothing there yet".
    let dangling = facts_of(&root.at("app/dangling/lib")).expect_err("the link names nothing");
    assert_ne!(dangling.kind(), io::ErrorKind::NotFound, "{dangling}");
}

#[test]
fn a_symlink_loop_is_an_error_not_a_verdict_or_a_hang() {
    let root = fixture_root("loop");
    root.dir("app", 0o755);
    let link = root.link(&root.at("app/loop"), "app/loop");
    let err = trees(&link).expect_err("a link that names itself cannot be inspected");
    assert!(err.contains("cannot be inspected"), "{err}");
}

#[test]
fn an_object_link_is_judged_by_the_directory_its_target_sits_in() {
    let root = fixture_root("object-link");
    let system_true = fs::canonicalize("/bin/true").expect("the system `true`");
    root.dir("app", 0o755);
    root.dir("bin", 0o755);
    root.dir("open", 0o777);
    fs::copy(&system_true, root.at("bin/true")).expect("a copy of `true` in a protected directory");
    fs::copy(&system_true, root.at("open/true")).expect("a copy of `true` in a writable directory");
    fs::set_permissions(root.at("bin/true"), fs::Permissions::from_mode(0o755))
        .expect("a fixture mode");
    fs::set_permissions(root.at("open/true"), fs::Permissions::from_mode(0o755))
        .expect("a fixture mode");
    let good = root.link(&root.at("bin/true"), "app/ok-true");
    let bad = root.link(&root.at("open/true"), "app/bad-true");
    objects(&good).expect("a link to a binary in a protected directory is admitted");
    let err = objects(&bad).expect_err("a link to a binary in a writable directory is refused");
    assert!(err.contains("group- or other-writable"), "{err}");
}
