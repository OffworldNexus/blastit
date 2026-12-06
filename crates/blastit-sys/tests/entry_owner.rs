//! Critical: the owner rule on a pinned entry and on the symbolic link it is named
//! by (`ADR-0010` §3, R7; #383 A), judged on real files and real links.
//!
//! `record_entry` takes the boot's uid as an argument, so the rule is driven for an
//! explicit `init_uid` with real files: an owner that is neither root nor that uid
//! is refused by name, with its fix, and a link is judged by its own owner. The
//! boot's own uid is admitted. Every case runs unprivileged; a root run gives the
//! fixture to a route uid instead, so the same assertions hold for either. No mock.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::os::unix::fs::{MetadataExt, lchown, symlink};
use std::path::Path;

use blastit_sys::pin::{EntryRefusal, record_entry};
use blastit_testkit::scratch::Scratch;

/// The uid the fixture is owned by, and the boot uid that is neither root nor it.
/// As root the fixture is given to a non-root uid and the boot is another one (root is
/// the caller, so neither can be it, and no runner's uid is assumed); an ordinary run
/// owns the fixture and names the next uid as its boot.
fn owner_and_other_boot() -> (u32, u32) {
    if rustix::process::geteuid().as_raw() == 0 {
        (1, 2)
    } else {
        let me = rustix::process::geteuid().as_raw();
        (me, me.wrapping_add(1))
    }
}

fn fixture(tag: &str) -> Scratch {
    Scratch::private(
        Path::new(env!("CARGO_TARGET_TMPDIR")),
        "blastit-entry-owner",
        tag,
    )
}

#[test]
fn the_entry_pin_admits_the_boots_own_uid_and_names_any_other_owner_with_its_fix() {
    let scratch = fixture("file");
    let file = scratch.write("index.php", b"<?php echo 1;");
    let (owner, other_boot) = owner_and_other_boot();
    if rustix::process::geteuid().as_raw() == 0 {
        std::os::unix::fs::chown(&file, Some(owner), None).expect("the fixture is chowned");
    }

    let (pin, _fd) = record_entry(&file, owner).expect("the boot's own uid owns the entry");
    assert!(pin.size > 0, "the record carries the entry's length");

    match record_entry(&file, other_boot) {
        Err(EntryRefusal::Owner(sentence)) => assert_eq!(
            sentence,
            format!(
                "{path} is a file owned by uid {owner}; only root or init's uid ({other_boot}) \
                 may own it. Fix: chown root {path}.",
                path = file.display()
            ),
            "the refusal names the file, its owner and the fix"
        ),
        other => panic!("an owner that is neither root nor the boot's uid is refused: {other:?}"),
    }
}

#[test]
fn the_entry_pin_judges_the_link_it_names_by_the_links_own_owner() {
    let scratch = fixture("link");
    let target = scratch.write("real.php", b"<?php echo 2;");
    let link = target.with_file_name("entry.php");
    symlink(&target, &link).expect("the link is created");
    let (owner, other_boot) = owner_and_other_boot();
    if rustix::process::geteuid().as_raw() == 0 {
        lchown(&link, Some(owner), None).expect("the link is given to a route uid");
    }

    let (pin, _fd) = record_entry(&link, owner).expect("the boot owns the link and its target");
    assert_eq!(
        pin.ino,
        std::fs::metadata(&target).expect("the target").ino(),
        "the record is the inode the link names"
    );

    match record_entry(&link, other_boot) {
        Err(EntryRefusal::Owner(sentence)) => assert_eq!(
            sentence,
            format!(
                "{path} is a symbolic link owned by uid {owner}; only root or init's uid \
                 ({other_boot}) may own it. Fix: chown -h root {path}.",
                path = link.display()
            ),
            "the link is refused by its own owner, with the link's fix"
        ),
        other => panic!("a link another uid owns is refused: {other:?}"),
    }
}
