//! The `HOME` and `TMPDIR` the Node and PHP views run with: one helper for both, so
//! the two variables are spelled once and name the same private directory. The
//! Python views (`blastit-view-python`, `blastit-py-shim`) still build their own.
//!
//! A view's `chdir`, `HOME`, `TMPDIR` and PHP's `sys_temp_dir` are one value (S6).
//! A PHP worker sets them in its own process with [`crate::set_env`]; a Node view
//! hands them to `exec` as the environment it starts with. Both take the pairs
//! from [`scratch_vars`], so neither can name a different directory.

use std::io;
use std::path::Path;

const HOME: &str = "HOME";
const TMPDIR: &str = "TMPDIR";

/// The variables a view's private scratch directory is named by.
pub const SCRATCH_VARS: [&str; 2] = [HOME, TMPDIR];

/// `HOME` and `TMPDIR`, both set to `dir`, as `(name, value)` pairs.
///
/// # Errors
///
/// [`io::Error`] of kind `InvalidInput` when `dir` is not a UTF-8 path or holds a
/// NUL byte: an environment value is a C string, and a path that cannot be spelled
/// as one is refused, not truncated.
pub fn scratch_vars(dir: &Path) -> io::Result<[(&'static str, String); 2]> {
    let value = dir.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not a UTF-8 path", dir.display()),
        )
    })?;
    if value.contains('\0') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the scratch directory holds a NUL byte",
        ));
    }
    Ok([(HOME, value.to_owned()), (TMPDIR, value.to_owned())])
}
