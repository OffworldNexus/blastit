//! The one place that knows how long a postgres proxy socket path may be.
//!
//! A path to an `AF_UNIX` socket is limited by the kernel to [`SUN_PATH_MAX`]
//! bytes. The postgres sockets of `check` and of `dev` are both named
//! `.s.PGSQL.<port>` and both sit below a runtime root under `$TMPDIR` for
//! `check` and under `$TMPDIR` or `$XDG_RUNTIME_DIR` for `dev`. A CI checkout or
//! a macOS `/var/folders/...` can make `$TMPDIR` deep. Each run measures
//! the longest socket it could bind with [`fits`] and, when it would not fit,
//! puts the directory that holds the sockets (`check`) or the whole runtime root
//! (`dev`, whose views reach their socket through their working directory) under
//! [`SHORT_BASE`] instead.

use std::path::Path;

/// The longest `AF_UNIX` path the kernel accepts, its trailing NUL excluded
/// (`sun_path` is 108 bytes).
pub(crate) const SUN_PATH_MAX: usize = 107;

/// The short base a run falls back to when the base it would otherwise use is
/// too deep for a socket.
pub(crate) const SHORT_BASE: &str = "/tmp";

/// The socket file name for `port`, the one name libpq looks for. The binds of
/// `check` and `dev` both name it here, so the longest one can be measured once;
/// the client-side URL template in `blastit-env` renders the same name.
pub(crate) fn socket_name(port: u16) -> String {
    format!(".s.PGSQL.{port}")
}

/// Whether a socket named for the highest port fits below `dir` in an `AF_UNIX`
/// path.
pub(crate) fn fits(dir: &Path) -> bool {
    dir.join(socket_name(u16::MAX)).as_os_str().len() <= SUN_PATH_MAX
}
