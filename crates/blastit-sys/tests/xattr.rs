//! Critical: the one attribute query (`blastit_sys::xattr`) on real files, by path and
//! by descriptor (`ADR-0018` §4, D6).
//!
//! A file with no attribute answers "absent" on both forms, and the same file answers
//! "present" once the attribute is set, through either form. A path that does not
//! exist and a file the caller may not read are errors, never "absent". A filesystem
//! without user extended attributes cannot set one, so its case prints the reason and
//! passes without asserting the "present" leg.

use std::fs::{self, File};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use blastit_sys::xattr::{value_len_fd, value_len_path};
use blastit_testkit::scratch::Scratch;
use rustix::fs::{XattrFlags, fsetxattr, setxattr};
use rustix::io::Errno;
use rustix::process::geteuid;

/// A user attribute: any filesystem with user xattrs takes it, and no other code reads it.
const ATTR: &str = "user.blastit-test";
const VALUE: &[u8] = b"set";

fn scratch(tag: &str) -> Scratch {
    Scratch::private(Path::new(env!("CARGO_TARGET_TMPDIR")), "xattr", tag)
}

/// Whether a set worked. `false`, with the reason on stderr, when the filesystem under
/// `dir` has no user extended attributes: the case then has nothing to assert.
fn supported(result: rustix::io::Result<()>, dir: &Scratch) -> io::Result<bool> {
    match result {
        Ok(()) => Ok(true),
        Err(errno) if errno == Errno::NOTSUP => {
            eprintln!(
                "skip: the filesystem under {} has no user extended attributes",
                dir.path().display()
            );
            Ok(false)
        }
        Err(errno) => Err(io::Error::from(errno)),
    }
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
    let dir = scratch("set-by-path");
    let path = dir.write("tagged", b"data");
    if !supported(
        setxattr(path.as_path(), ATTR, VALUE, XattrFlags::empty()),
        &dir,
    )? {
        return Ok(());
    }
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
    let dir = scratch("set-by-fd");
    let path = dir.write("tagged", b"data");
    let file = File::options().read(true).write(true).open(&path)?;
    if !supported(fsetxattr(&file, ATTR, VALUE, XattrFlags::empty()), &dir)? {
        return Ok(());
    }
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
/// error, not "absent". Root reads any file, so the case is skipped for root.
#[test]
fn a_refused_read_is_an_error_never_an_absent_attribute() -> io::Result<()> {
    if geteuid().is_root() {
        eprintln!("skip: root reads any file, so no read is refused to test");
        return Ok(());
    }
    let dir = scratch("refused");
    let path = dir.write("locked", b"data");
    if !supported(
        setxattr(path.as_path(), ATTR, VALUE, XattrFlags::empty()),
        &dir,
    )? {
        return Ok(());
    }
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000))?;
    let outcome = value_len_path(&path, ATTR);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;
    match outcome {
        Err(err) => assert_eq!(err.kind(), io::ErrorKind::PermissionDenied),
        Ok(answer) => panic!("an unreadable file must not answer {answer:?}"),
    }
    Ok(())
}
