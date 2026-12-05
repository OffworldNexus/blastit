//! The running kernel's release, read from `uname(2)`.
//!
//! Decisions that depend on the kernel read it here rather than guessing: the
//! watcher's `AT_HANDLE_FID` (Linux 6.5+), and whether a refused watcher can be
//! a missing `CAP_SYS_ADMIN` at all (Linux 5.13+ opens the file-handle group to
//! an unprivileged caller).

use std::ffi::CStr;

/// `(major, minor)` of the running kernel, or `None` when `uname(2)` fails or
/// the release does not start with two numbers.
#[must_use]
pub fn version() -> Option<(u32, u32)> {
    // SAFETY: `utsname` is plain old data, so all-zero is a valid value, and
    // `uname` fills it before it is read.
    let mut uts: libc::utsname = unsafe { std::mem::zeroed() };
    // SAFETY: `uname` takes one writable pointer to a `utsname`.
    if unsafe { libc::uname(&mut uts) } == -1 {
        return None;
    }
    // SAFETY: `uname` filled `release` with a NUL-terminated string, and the
    // borrow ends before `uts` is dropped.
    let release = unsafe { CStr::from_ptr(uts.release.as_ptr()) };
    let release = release.to_string_lossy();
    let mut numbers = release.split('.').filter_map(|part| {
        let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
        digits.parse::<u32>().ok()
    });
    match (numbers.next(), numbers.next()) {
        (Some(major), Some(minor)) => Some((major, minor)),
        _ => None,
    }
}
