//! The `HOME` and `TMPDIR` the Node, PHP and Python views run with: one helper for
//! all of them, so the two variables are spelled once and name the same private
//! directory.
//!
//! A view's `chdir`, `HOME`, `TMPDIR` and PHP's `sys_temp_dir` are one value (S6).
//! A PHP worker sets them in its own process with [`crate::set_env`]; a Node view
//! hands them to `exec` as the environment it starts with; a Python view assigns
//! them to `os.environ`. All three take the pairs from [`scratch_vars`], so none
//! can name a different directory.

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

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::io::ErrorKind;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    use super::scratch_vars;

    #[test]
    fn a_scratch_directory_that_is_not_utf8_is_refused_not_lossily_spelled() {
        let dir = Path::new(OsStr::from_bytes(b"/tmp/scratch-\xff"));
        let refused =
            matches!(scratch_vars(dir), Err(err) if err.kind() == ErrorKind::InvalidInput);
        assert!(refused, "a non-UTF-8 scratch directory must be refused");
    }
}
