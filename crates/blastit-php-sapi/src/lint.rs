//! The compile-only check of one PHP file (#643): the shim's `blastit_php_lint`, which
//! compiles the file and never runs it. A save's compile check (`blastit-view-php`'s `lint`)
//! asks for this and nothing else.
//!
//! The symbol is resolved on the shim's own handle (`Loaded::lint_symbol`, in `loader.rs`),
//! and every answer is a value: a file that does not compile is a [`LintOutcome::Refused`],
//! and a shim that cannot answer is a [`LintError`], which says nothing about the file.

use core::ffi::c_char;
use std::ffi::CString;
use std::fmt;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use crate::loader::Loaded;

/// The most of PHP's message a compile-only check keeps: one line, and the shim's own
/// cap ([`LINT_MESSAGE_MAX`] minus its NUL) is the bound.
pub const LINT_MESSAGE_MAX: usize = 512;

/// What a compile-only check of one file found. Nothing in the file ran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LintOutcome {
    /// The file compiles.
    Compiles,
    /// The file does not compile: PHP's own message, and the line it names (`0`
    /// when it names none).
    Refused {
        /// The line PHP named, or `0`.
        line: i64,
        /// PHP's message, without the file's contents.
        message: String,
    },
}

/// Why a compile-only check gave no answer about the file. Each variant is a fact
/// about the shim or the call, never a verdict on the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LintError {
    /// This shim exports no `blastit_php_lint`: it was built before the check.
    Absent,
    /// The worker is not initialised, or it is a view the caller did not start.
    NotInitialised,
    /// The path holds a NUL byte, so it cannot be a C string.
    Nul,
    /// The shim refused the call (`-1` a caller bug, `-2` no request could start).
    Refused {
        /// The negative code the shim returned.
        code: i32,
    },
}

impl fmt::Display for LintError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Absent => f.write_str("this shim has no blastit_php_lint"),
            Self::NotInitialised => f.write_str("the worker is not initialised"),
            Self::Nul => f.write_str("the entry path holds a NUL byte"),
            Self::Refused { code } => {
                write!(f, "the shim refused the compile check (code {code})")
            }
        }
    }
}

impl std::error::Error for LintError {}

impl Loaded {
    /// Compiles `path` and never runs it (#643): the shim's `blastit_php_lint`, which is what
    /// a save's compile check asks. Only meaningful after [`Loaded::worker_init`].
    ///
    /// # Errors
    ///
    /// [`LintError`] when this shim cannot answer (no symbol, not initialised, a NUL in the
    /// path, or a refusal of the call). None of these says the file is broken.
    pub fn lint(&self, path: &Path) -> Result<LintOutcome, LintError> {
        if self.shim.is_null() || !self.initialized {
            return Err(LintError::NotInitialised);
        }
        let Some(lint) = self.lint_symbol() else {
            return Err(LintError::Absent);
        };
        // The raw bytes, never a lossy rewrite: a path PHP opens must be the one it is checked as.
        let path = CString::new(path.as_os_str().as_bytes()).map_err(|_| LintError::Nul)?;
        let mut message = vec![0_u8; LINT_MESSAGE_MAX];
        let mut line: i64 = 0;
        // SAFETY: `path` is NUL-terminated and outlives the call; `message` is writable for
        // its whole length and the shim writes at most `len - 1` bytes plus a NUL; `line` is
        // a live `i64` the shim writes once.
        let code = unsafe {
            lint(
                path.as_ptr(),
                message.as_mut_ptr().cast::<c_char>(),
                message.len(),
                core::ptr::from_mut(&mut line),
            )
        };
        match code {
            0 => Ok(LintOutcome::Compiles),
            1 => {
                let end = message
                    .iter()
                    .position(|byte| *byte == 0)
                    .unwrap_or(message.len());
                message.truncate(end);
                Ok(LintOutcome::Refused {
                    line,
                    message: String::from_utf8_lossy(&message).into_owned(),
                })
            }
            code => Err(LintError::Refused { code }),
        }
    }
}
