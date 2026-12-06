//! Critical: the one attribute query (`blastit_sys::xattr`) on real files, by path and
//! by descriptor (`ADR-0018` §4, D6).
//!
//! A file with no attribute answers "absent" on both forms, and the same file answers
//! "present" once the attribute is set, through either form. A path that does not
//! exist and a file the caller may not read are errors, never "absent". The cases that
//! set a user attribute need a scratch filesystem that takes one; when none does, they
//! fail and name the requirement rather than pass without asserting anything.

use std::fs::{self, File};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use blastit_sys::xattr::{value_len_fd, value_len_path};
use blastit_testkit::scratch::Scratch;
use rustix::fs::{XattrFlags, fsetxattr, setxattr};
use rustix::process::geteuid;

/// A user attribute: any filesystem with user xattrs takes it, and no other code reads it.
const ATTR: &str = "user.blastit-test";
const VALUE: &[u8] = b"set";

fn scratch(tag: &str) -> Scratch {
    Scratch::private(Path::new(env!("CARGO_TARGET_TMPDIR")), "xattr", tag)
}

/// A scratch directory on the first base whose filesystem accepts a user attribute:
/// `CARGO_TARGET_TMPDIR`, then `/dev/shm`, then `/var/tmp`. A base that refuses the
/// probe is dropped (its directory is removed on drop). Panics, naming the requirement,
/// when no base takes one.
fn user_xattr_scratch(tag: &str) -> Scratch {
    let bases = [
        Path::new(env!("CARGO_TARGET_TMPDIR")),
        Path::new("/dev/shm"),
        Path::new("/var/tmp"),
    ];
    for base in bases.into_iter().filter(|base| base.is_dir()) {
        let dir = Scratch::private(base, "xattr", tag);
        let probe = dir.write("probe", b"data");
        if setxattr(probe.as_path(), ATTR, VALUE, XattrFlags::empty()).is_ok() {
            return dir;
        }
    }
    panic!(
        "no scratch filesystem supports user.* xattrs (tried CARGO_TARGET_TMPDIR, /dev/shm, \
         /var/tmp); mount one with user_xattr (ext4/xfs/btrfs/tmpfs>=6.6)"
    );
}

/// A file with no such attribute is absent through the path and through the descriptor.
#[test]
fn a_file_without_the_attribute_answers_absent_on_both_forms() -> io::Result<()> {
    let dir = scratch("absent");
    let path = dir.write("plain", b"data");
    let file = File::open(&path)?;
    assert_eq!(value_len_path(&path, ATTR)?, None, "the path form");
    assert_eq!(value_len_fd(&file, ATTR)?, None, "the descriptor form");
    Ok(())
}

/// Once the path sets the attribute, the same file answers present through both forms.
#[test]
fn an_attribute_set_by_path_answers_present_on_both_forms() -> io::Result<()> {
    let dir = user_xattr_scratch("set-by-path");
    let path = dir.write("tagged", b"data");
    setxattr(path.as_path(), ATTR, VALUE, XattrFlags::empty())?;
    let file = File::open(&path)?;
    assert_eq!(
        value_len_path(&path, ATTR)?,
        Some(VALUE.len()),
        "the path form"
    );
    assert_eq!(
        value_len_fd(&file, ATTR)?,
        Some(VALUE.len()),
        "the descriptor form"
    );
    Ok(())
}

/// An attribute set through a descriptor is the same attribute the path form reads.
#[test]
fn an_attribute_set_through_a_descriptor_answers_present_on_the_path_form() -> io::Result<()> {
    let dir = user_xattr_scratch("set-by-fd");
    let path = dir.write("tagged", b"data");
    let file = File::options().read(true).write(true).open(&path)?;
    fsetxattr(&file, ATTR, VALUE, XattrFlags::empty())?;
    assert_eq!(
        value_len_path(&path, ATTR)?,
        Some(VALUE.len()),
        "the path form"
    );
    assert_eq!(
        value_len_fd(&file, ATTR)?,
        Some(VALUE.len()),
        "the descriptor form"
    );
    Ok(())
}

/// A path that does not exist is an error with `NotFound`, never an absent attribute.
#[test]
fn a_missing_path_is_an_error_never_an_absent_attribute() -> io::Result<()> {
    let dir = scratch("missing");
    let missing = dir.path().join("not-there");
    let Err(err) = value_len_path(&missing, ATTR) else {
        panic!("a missing path has no attribute answer at all");
    };
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
    Ok(())
}

/// A file the caller may not read cannot be asked for a user attribute: `EACCES` is an
/// error, not "absent". Root reads any file, so as root no read is refused and the
/// attribute still answers present; the case asserts whichever holds for the uid it runs as.
#[test]
fn a_refused_read_is_an_error_never_an_absent_attribute() -> io::Result<()> {
    let dir = user_xattr_scratch("refused");
    let path = dir.write("locked", b"data");
    setxattr(path.as_path(), ATTR, VALUE, XattrFlags::empty())?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000))?;
    let outcome = value_len_path(&path, ATTR);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;
    if geteuid().is_root() {
        assert_eq!(
            outcome?,
            Some(VALUE.len()),
            "as root the read is not refused"
        );
        return Ok(());
    }
    match outcome {
        Err(err) => assert_eq!(err.kind(), io::ErrorKind::PermissionDenied),
        Ok(answer) => panic!("an unreadable file must not answer {answer:?}"),
    }
    Ok(())
}
