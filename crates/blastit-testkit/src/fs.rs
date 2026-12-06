//! Directory creation with an explicit mode, whatever the caller's umask says.
//!
//! `create_dir_all` asks for `0777` and lets the umask clear its bits, so under
//! `umask 002` a fixture's `.venv/bin` came out `0775`, and the handoff refuses
//! a project binary below any directory another user can write. These helpers
//! name the mode instead. A umask can only clear bits, so the result is the
//! requested mode or a tighter one: `0755` stays `0755` under `002` and `022`,
//! and a `077` umask makes it `0700`, which the handoff accepts too.

use std::fs::DirBuilder;
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;

/// Creates `path` and its missing parents, each `0755`: every fixture directory
/// that is not a per-run scratch root. Deployment fixtures are `0755` too, because
/// the view uids a dropped boot runs as must traverse them.
pub fn create_dirs(path: &Path) -> io::Result<()> {
    build(0o755, path, true)
}

/// Creates `path` and its missing parents, each `0700`. The criterion is who has
/// to reach the directory: use it for a per-run scratch root that only the test's
/// own uid traverses, one made for a single run and never read by another user or
/// by a dropped view uid. Anything a boot, a handoff's ancestor walk or another uid
/// must reach is `create_dirs`, even when a test later chmods it.
pub fn create_private_dirs(path: &Path) -> io::Result<()> {
    build(0o700, path, true)
}

/// Creates `path` alone, `0755`, and fails with `AlreadyExists` when anything is
/// already there. The creation is exclusive: a symlink at `path` is not followed
/// and not reused, and a parent that is missing is an error, not created.
pub fn create_new_dir(path: &Path) -> io::Result<()> {
    build(0o755, path, false)
}

/// [`create_new_dir`] at `0700`, for a scratch directory only the test's uid reaches.
pub fn create_new_private_dir(path: &Path) -> io::Result<()> {
    build(0o700, path, false)
}

#[expect(
    clippy::disallowed_methods,
    reason = "this is the one place a fixture directory is made: the mode is named here, never inherited from the umask"
)]
fn build(mode: u32, path: &Path, recursive: bool) -> io::Result<()> {
    DirBuilder::new()
        .recursive(recursive)
        .mode(mode)
        .create(path)
}
