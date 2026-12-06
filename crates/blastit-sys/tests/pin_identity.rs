//! `TESTING_PLAN.md` §6 — fail-closed runtime integrity: a shared object whose
//! identity moved after blastit inspected it is refused, in both shapes the boot
//! reaches.
//!
//! Two checks carry that rule, and this file is their witness:
//!
//! 1. **The pin itself** (`blastit_sys::pin::open_pinned`, `pin.rs:62-63`), which
//!    `stage0/exec.rs` calls for every Python boot before the `execve`: the
//!    path was replaced between "blastit inspected it" and the open that pins it.
//! 2. **The live descriptor** — the `fstat`-against-the-record comparison
//!    `stage1/adopt.rs:316-328` runs on the descriptor stage 0 handed over. A real
//!    `dup2` of another file onto that descriptor number is the only way to
//!    produce the state, and it cannot be driven end-to-end: stage 0 pins and
//!    stage 1 re-checks inside one `execve` chain, whose only entry point is the
//!    internal `--stage=1 --config-fd` grammar with a hand-written configuration
//!    document. So the mechanism is driven here, against the same `(st_dev,
//!    st_ino)` pair both sides compare, with real files and real descriptors.
//!
//! No `Mock*`, no `#[ignore]`, no skip: every case is a real file on a real
//! filesystem under `/tmp/opencode`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use blastit_sys::pin::{
    Pin, PinError, PinnedKind, SharedObject, VerifyError, open_followed, owner_refusal, seal_held,
    verify_held,
};
use blastit_sys::read_sealed;
use blastit_testkit::scratch::Scratch;

/// A private scratch directory named for `tag`, under the cargo target directory.
fn fixture_scratch(tag: &str) -> Scratch {
    Scratch::private(Path::new(env!("CARGO_TARGET_TMPDIR")), "blastit-pin", tag)
}

/// The `(st_dev, st_ino)` a path names right now.
fn identity_of(path: &Path) -> (u64, u64) {
    let meta = std::fs::metadata(path).expect("a fixture file's metadata");
    (meta.dev(), meta.ino())
}

/// §6: a path replaced after inspection is refused with both inodes and the fix,
/// while the descriptor already pinned keeps the file it inspected.
#[test]
fn a_path_replaced_after_inspection_is_refused_with_both_inodes() {
    let scratch = fixture_scratch("replace");
    let inspected = scratch.write("libpython3.14.so.1.0", b"the inspected object");
    let replacement = scratch.write("replacement", b"a different object");
    let pinned = SharedObject::open(&inspected, None).expect("a regular file pins");
    let record = pinned.identity().expect("the identity stage 0 records");
    let replacement_record = identity_of(&replacement);
    assert_ne!(
        record.1, replacement_record.1,
        "the fixture needs two identities"
    );

    // `mv replacement libpython…`, which is what deploying a rebuilt library does.
    std::fs::rename(&replacement, &inspected).expect("replace the path");

    let refused = SharedObject::open(&inspected, Some(record))
        .expect_err("the path no longer names the object that was inspected");
    let PinError::IdentityChanged { .. } = &refused else {
        panic!("the refusal is the identity change, not {refused:?}");
    };
    assert_eq!(
        refused.to_string(),
        format!(
            "{} was replaced after blastit inspected it (inode {} is now {}); restore the file \
             and restart blastit",
            inspected.display(),
            record.1,
            replacement_record.1
        ),
        "the refusal names both identities and the fix"
    );

    // Accepted twin: recording the identity the path *now* names pins it.
    SharedObject::open(&inspected, Some(replacement_record))
        .expect("the object the path now names pins");

    // And the descriptor pinned before the swap still names the inspected file:
    // nothing re-opens by path after the pin.
    assert_eq!(
        pinned.identity().expect("the pinned identity"),
        record,
        "the pin keeps the file it opened"
    );
}

/// §6: a descriptor whose file was swapped under it (a real `dup2`, the state
/// `stage1/adopt.rs` refuses) no longer matches the identity stage 0 recorded.
#[test]
fn a_descriptor_swapped_under_the_pin_reports_the_new_inode() {
    let scratch = fixture_scratch("dup2");
    let inspected = scratch.write("libpython3.14.so.1.0", b"the inspected object");
    let replacement = scratch.write("replacement", b"a different object");
    let pinned = SharedObject::open(&inspected, None).expect("a regular file pins");
    let record = pinned.identity().expect("the identity stage 0 records");
    let replacement_record = identity_of(&replacement);
    assert_ne!(record, replacement_record, "the fixture needs two files");

    // The real swap: the number stage 0 recorded now names another file, so the
    // `fstat` stage 1 performs reads a different identity from its record.
    let swapped = std::fs::File::open(&replacement).expect("the replacement opens");
    // SAFETY: both descriptors are open in this process; `dup2` atomically makes
    // the pinned number name the replacement and closes its old description.
    let rc = unsafe { libc::dup2(swapped.as_raw_fd(), pinned.as_raw_fd()) };
    assert!(rc >= 0, "dup2: {}", std::io::Error::last_os_error());

    assert_eq!(
        pinned.identity().expect("the swapped identity"),
        replacement_record,
        "the live descriptor reports its new file"
    );
    assert_ne!(
        pinned.identity().expect("the swapped identity"),
        record,
        "the recorded identity and the live descriptor disagree, which is the refusal"
    );
    // Only the descriptor betrays the swap: the file the record names is intact,
    // so a boot that compared paths instead would serve the wrong object.
    SharedObject::open(&inspected, Some(record))
        .expect("the file the record names is still the inspected one");
    SharedObject::open(&inspected, Some(replacement_record))
        .expect_err("pinning the path against the wrong identity is refused");
}

/// #507: a loader's held descriptor is judged by the inode it keeps, never by the path
/// it came from. A swap of the path is no change to the held object; a rewrite of that
/// inode is, and it is named by the field that differs.
#[test]
fn a_held_descriptor_is_judged_by_its_inode_not_its_path() {
    let scratch = fixture_scratch("held");
    let inspected = scratch.write("shim.node", b"the inspected addon");
    let pin = Pin::record(&inspected).expect("the path records");
    let held = open_followed(&inspected).expect("the path opens");
    verify_held(&pin, held.as_fd()).expect("the held descriptor is the recorded object");

    // A replacement renamed over the path: the descriptor still keeps the inode it opened.
    // The rename unlinks that inode, and an unlink bumps its ctime, whenever the kernel's
    // timestamp tick has moved on (the sleep makes that the case on every host, not only
    // on the runners whose clock granularity shows it). So the held inode may report a
    // ctime change, and must never be called a different file: the path swap is no change
    // of device, inode or length.
    std::thread::sleep(std::time::Duration::from_millis(50));
    let replacement = scratch.write("replacement", b"a different addon");
    std::fs::rename(&replacement, &inspected).expect("replace the path");
    match verify_held(&pin, held.as_fd()) {
        Ok(()) | Err(VerifyError::Changed("its contents or metadata changed (ctime)")) => {}
        other => panic!("a swapped path must not change a held inode's identity, got {other:?}"),
    }

    // A rewrite of the held inode itself, through its own descriptor's `/proc` spelling:
    // the new length is what the check names.
    let through = format!("/proc/self/fd/{}", held.as_raw_fd());
    std::fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(&through)
        .and_then(|mut file| std::io::Write::write_all(&mut file, b"x"))
        .expect("rewrite the held inode");
    match verify_held(&pin, held.as_fd()) {
        Err(VerifyError::Changed(reason)) => assert_eq!(reason, "its length changed"),
        other => panic!("a rewritten held inode is refused by its length, got {other:?}"),
    }
}

/// #507: a link is followed when the descriptor is opened, so the held object is the file
/// the link names, and the pin recorded through the same link judges it.
#[test]
fn a_held_descriptor_opened_through_a_link_is_the_file_the_link_names() {
    let scratch = fixture_scratch("held-link");
    let target = scratch.write("shim-target.node", b"the addon");
    let link = scratch.path().join("shim.node");
    std::os::unix::fs::symlink(&target, &link).expect("the link");
    let pin = Pin::record(&link).expect("the link records through its target");
    let held = open_followed(&link).expect("the link opens through its target");
    verify_held(&pin, held.as_fd()).expect("the target the link names is the recorded object");
}

/// #507: the sealed copy holds the bytes the boot verified, whatever the file does
/// afterwards in place, and the copy refuses every write to itself.
#[test]
fn a_sealed_copy_keeps_the_verified_bytes_and_refuses_writes() {
    let scratch = fixture_scratch("sealed");
    let inspected = scratch.write("shim.node", b"the verified addon");
    let pin = Pin::record(&inspected).expect("the path records");
    let copy = seal_held(&pin, "blastit-test-shim").expect("the verified object seals");

    // The original is rewritten in place: the same inode, a new length.
    std::fs::write(&inspected, b"rewritten").expect("rewrite the original in place");

    let bytes = read_sealed(copy.as_fd(), 64).expect("the copy reads");
    assert_eq!(
        bytes, b"the verified addon",
        "the copy keeps the verified bytes"
    );

    let refused = std::fs::OpenOptions::new()
        .write(true)
        .open(format!("/proc/self/fd/{}", copy.as_raw_fd()))
        .and_then(|mut file| std::io::Write::write_all(&mut file, b"x"))
        .map_err(|err| err.raw_os_error());
    assert!(
        matches!(refused, Err(Some(libc::EPERM | libc::EACCES))),
        "a write to the sealed copy is refused, got {refused:?}"
    );
}

/// #478: the owner rule every pinned path shares. Root and init's own uid are
/// admitted; any other owner is refused with the path, the owner and the `chown`
/// that fixes it, and a link is fixed with `chown -h`, the only way to change a
/// link's own owner.
#[test]
fn the_owner_rule_admits_root_and_init_and_names_any_other_owner_with_its_fix() {
    let file = Path::new("/srv/app/index.php");
    assert_eq!(owner_refusal(file, PinnedKind::File, 0, 1000), None);
    assert_eq!(owner_refusal(file, PinnedKind::File, 1000, 1000), None);
    assert_eq!(
        owner_refusal(file, PinnedKind::File, 1001, 1000).as_deref(),
        Some(
            "/srv/app/index.php is a file owned by uid 1001; only root or init's uid (1000) may \
             own it. Fix: chown root /srv/app/index.php."
        )
    );
    assert_eq!(
        owner_refusal(Path::new("/srv/app/open"), PinnedKind::Folder, 1001, 1000).as_deref(),
        Some(
            "/srv/app/open is a folder owned by uid 1001; only root or init's uid (1000) may own \
             it. Fix: chown root /srv/app/open."
        )
    );
    assert_eq!(
        owner_refusal(Path::new("/srv/app/current"), PinnedKind::Link, 1001, 1000).as_deref(),
        Some(
            "/srv/app/current is a symbolic link owned by uid 1001; only root or init's uid \
             (1000) may own it. Fix: chown -h root /srv/app/current."
        )
    );
}
