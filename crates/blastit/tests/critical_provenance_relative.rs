//! A relative path is judged through its working directory, the way the kernel
//! resolves it: every folder on the working directory's chain is on the path's
//! way, so an owner or a mode there decides the path (#478).
//!
//! `set_current_dir` is process-global, so this binary holds the one test that
//! changes the working directory. The refusal names the folder the relative path
//! sits in, and the admitted twin decides the same relative path for this uid.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use blastit::host::{facts_of, plain_is_protected, protected};
use blastit_testkit::scratch::Scratch;

/// The first candidate base that is a folder no other uid can write, with a
/// scratch folder under it. The workspace's own `target/` is not used first: its
/// ancestors can be group-writable on a developer's checkout, which would refuse
/// the admitted twin for a reason this test is not about.
fn fixture(euid: u32) -> Scratch {
    let bases = [
        std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from),
        Some(PathBuf::from(env!("CARGO_TARGET_TMPDIR"))),
    ];
    bases
        .into_iter()
        .flatten()
        .find_map(|base| {
            blastit_testkit::fs::create_dirs(&base).ok()?;
            let scratch = Scratch::shared(&base, "blastit-relative", "cwd-chain");
            fs::set_permissions(scratch.path(), fs::Permissions::from_mode(0o755)).ok()?;
            let admitted =
                facts_of(scratch.path()).is_ok_and(|facts| protected(&facts, euid).is_ok());
            admitted.then_some(scratch)
        })
        .expect(
            "no fixture base this suite can use is a folder no other uid can write: make \
             $XDG_RUNTIME_DIR a folder owned by this uid with no group or other write bit",
        )
}

#[test]
fn a_relative_path_is_judged_through_every_folder_of_its_working_directory() {
    let euid = rustix::process::geteuid().as_raw();
    assert_ne!(
        euid, 0,
        "critical_provenance_relative decides foreign owners by naming an init uid that is not \
         the owner of its fixtures, which needs an ordinary uid"
    );
    let original = std::env::current_dir().expect("the working directory");
    let scratch = fixture(euid);
    let base = fs::canonicalize(scratch.path()).expect("the scratch folder");
    let open = base.join("open");
    let app = open.join("app");
    blastit_testkit::fs::create_dirs(&app).expect("the working directory");
    for folder in [&base, &open, &app] {
        fs::set_permissions(folder, fs::Permissions::from_mode(0o755)).expect("a folder mode");
    }
    let handler = app.join("handler.php");
    fs::write(&handler, "<?php").expect("the handler");
    fs::set_permissions(&handler, fs::Permissions::from_mode(0o644)).expect("its mode");

    std::env::set_current_dir(&app).expect("enter the working directory");
    let refused = plain_is_protected(Path::new("handler.php"), euid + 1);
    let admitted = plain_is_protected(Path::new("handler.php"), euid);
    std::env::set_current_dir(&original).expect("leave the working directory");

    let err = refused.expect_err("a folder of the working directory another uid owns");
    assert!(
        err.contains(&format!(
            "{} is a folder owned by uid {euid}; only root or init's uid ({}) may own it. Fix: \
             chown root {}.",
            app.display(),
            euid + 1,
            app.display()
        )),
        "the working directory is named with its chown fix: {err}"
    );
    admitted.expect("the same relative path, decided for this uid, is admitted");
}
