use std::ffi::{CString, OsStr};
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;

use blastit_sys::pipe;

use crate::dev_learn::DevRoot;
use crate::host::Reexec;
use crate::logs::{Emitter, fail};

/// Fails a `blastit dev` boot with a diagnostic on stderr and exit `1`
/// (§1.1: a startup error writes zero bytes on stdout).
///
/// The root is removed by [`fail_dev_root`] or [`fail_with_root`] when one
/// exists; `_exit` runs no destructor, which is why every parent failure after
/// [`DevRoot::create`] goes through one of those helpers.
pub(super) fn dev_fail(message: &str) -> ! {
    eprintln!("blastit dev: {message}");
    crate::coverage::flush();
    // SAFETY: the boot is aborting; `_exit` runs no handler.
    unsafe { libc::_exit(1) }
}

/// Fails a `blastit dev` boot with a sentence that already names it.
///
/// The discovery's refusals start with `blastit {cmd}: `; a printer that added
/// its own head produced `blastit dev: blastit dev: …`. This one writes the
/// sentence verbatim on descriptor 2 and exits `1`.
#[cfg_attr(not(feature = "python"), allow(dead_code))]
pub(super) fn dev_refuse(message: &str) -> ! {
    eprintln!("{message}");
    crate::coverage::flush();
    // SAFETY: the boot is aborting; `_exit` runs no handler.
    unsafe { libc::_exit(1) }
}

/// Removes `root` (`R20`) and aborts via [`dev_fail`].
pub(super) fn fail_dev_root(root: &DevRoot, message: &str) -> ! {
    root.cleanup();
    dev_fail(message)
}

/// Removes `root` (`R20`) and aborts via [`fail`] on `emitter`.
pub(super) fn fail_with_root(emitter: &Emitter, root: &DevRoot, message: &str) -> ! {
    root.cleanup();
    fail(emitter, message)
}

/// `blastit_sys::pipe` for `dev` after [`DevRoot::create`]: cleans `root` on
/// failure before exiting (`R20`).
pub(super) fn pipe_dev(emitter: &Emitter, root: &DevRoot, what: &str) -> (OwnedFd, OwnedFd) {
    match pipe() {
        Ok(pair) => pair,
        Err(err) => fail_with_root(emitter, root, &format!("{what}: {err}")),
    }
}

/// An argument or path as a [`CString`] after [`DevRoot::create`], cleaning
/// `root` if a NUL byte makes the re-exec impossible (`R20`).
pub(super) fn cstring_dev(root: &DevRoot, value: impl AsRef<OsStr>) -> CString {
    match CString::new(value.as_ref().as_bytes().to_vec()) {
        Ok(value) => value,
        Err(_) => fail_dev_root(root, "an argument contains a NUL byte"),
    }
}

/// [`reexec_argv`] for `dev` after [`DevRoot::create`], cleaning `root` on any
/// NUL-byte failure (`R20`).
pub(super) fn reexec_argv_dev(root: &DevRoot, reexec: &Reexec) -> Vec<CString> {
    let mut argv = vec![cstring_dev(root, &reexec.program)];
    argv.extend(reexec.prefix.iter().map(|arg| cstring_dev(root, arg)));
    argv
}
