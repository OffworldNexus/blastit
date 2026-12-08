//! Critical: the access-ACL half of the `node` binary's write rule, on real files
//! (`ADR-0018` §4, R7).
//!
//! The ACL is written as the raw `posix_acl_xattr` blob that `setfacl -m` stores, so
//! no `setfacl` binary is needed. Only the root leg of `e2e_prod_refusals` reaches
//! the group-root branch of the rule (a file an unprivileged caller owns cannot have
//! gid 0); here the attribute itself is proved on a real file. A filesystem without
//! ACL support fails the test and names the fix: the attribute cannot be set, so the
//! rule is not proved on that host.

use std::fs::{self, File};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use blastit_sys::node_binary::{ACCESS_ACL, binary_refusal, has_access_acl};
use blastit_testkit::scratch::Scratch;
use rustix::fs::{XattrFlags, fsetxattr};
use rustix::io::Errno;

/// `ACL_UNDEFINED_ID`: the owner, group and other entries carry no uid.
const UNDEFINED: u32 = u32::MAX;

/// A `posix_acl_xattr` value: version 2, then the owner, a named user with `rwx`,
/// the group, the mask (`rwx`, so the group class of the mode reads as writable) and
/// the other entry, in the kernel's required order.
fn access_acl(named_uid: u32) -> Vec<u8> {
    fn entry(tag: u16, perm: u16, id: u32) -> Vec<u8> {
        let mut bytes = tag.to_le_bytes().to_vec();
        bytes.extend(perm.to_le_bytes());
        bytes.extend(id.to_le_bytes());
        bytes
    }
    let mut value = 2_u32.to_le_bytes().to_vec();
    value.extend(entry(0x01, 6, UNDEFINED)); // ACL_USER_OBJ rw-
    value.extend(entry(0x02, 7, named_uid)); // ACL_USER rwx
    value.extend(entry(0x04, 4, UNDEFINED)); // ACL_GROUP_OBJ r--
    value.extend(entry(0x10, 7, UNDEFINED)); // ACL_MASK rwx
    value.extend(entry(0x20, 4, UNDEFINED)); // ACL_OTHER r--
    value
}

/// A scratch directory for one case, removed when the case passes and kept as
/// evidence when it fails.
fn scratch(tag: &str) -> Scratch {
    Scratch::private(Path::new(env!("CARGO_TARGET_TMPDIR")), "node-binary", tag)
}

/// The file a case judges, mode `0755`, written fresh into `dir`.
fn binary(dir: &Scratch) -> io::Result<PathBuf> {
    let path = dir.write("node", b"#!/bin/sh\n");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
    Ok(path)
}

/// A file with no ACL has no access-ACL attribute, so it is not an ACL file.
#[test]
fn a_file_without_an_access_acl_is_not_judged_by_one() -> io::Result<()> {
    let dir = scratch("plain");
    let path = binary(&dir)?;
    let file = File::open(&path)?;
    assert!(
        !has_access_acl(&file)?,
        "a plain file carries no access ACL"
    );
    assert_eq!(
        binary_refusal(&path)?,
        None,
        "0755 is admitted by the mode rule"
    );
    Ok(())
}

/// A named user entry is an access ACL on the file it is set on. Its group class
/// then reads as writable (the mask), which is the shape the root-group rule must see
/// through. Panics, naming the fix, where the filesystem has no ACLs.
#[test]
fn a_named_user_entry_is_an_access_acl_on_the_file_it_is_set_on() -> io::Result<()> {
    let dir = scratch("named");
    let path = binary(&dir)?;
    let file = File::open(&path)?;
    match fsetxattr(&file, ACCESS_ACL, &access_acl(4_321), XattrFlags::empty()) {
        Ok(()) => {}
        Err(errno) if errno == Errno::NOTSUP => panic!(
            "the filesystem under {} has no ACL support, so the access-ACL rule cannot be \
             tested on it: mount the temp directory with ACL support (e.g. point \
             CARGO_TARGET_DIR at an ext4/xfs/tmpfs directory; this scratch lives in target/tmp)",
            dir.path().display()
        ),
        Err(errno) => return Err(io::Error::from(errno)),
    }
    assert!(has_access_acl(&file)?, "the named entry is an access ACL");
    let mode = fs::metadata(&path)?.permissions().mode() & 0o7777;
    assert_eq!(
        mode & 0o020,
        0o020,
        "the mask shows as the group class: {mode:o}"
    );
    // The gid here is the caller's, not root's, so the group rule refuses it first; the
    // ACL branch itself needs gid 0 and is proved by the root leg.
    assert!(
        binary_refusal(&path)?.is_some(),
        "a writable group class is refused"
    );
    Ok(())
}
