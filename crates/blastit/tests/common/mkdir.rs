//! Directory creation with an explicit mode, whatever the caller's umask says.
//!
//! `create_dir_all` asks for `0777` and lets the umask clear its bits, so under
//! `umask 002` a fixture's `.venv/bin` came out `0775`, and the handoff refuses
//! a project binary below any directory another user can write. These helpers
//! name the mode instead. A umask can only clear bits, so the result is the
//! requested mode or a tighter one: `0755` stays `0755` under `002` and `022`,
//! and a `077` umask makes it `0700`, which the handoff accepts too.
//!
//! Each fixture module that makes a directory includes this file by path, so a
//! test binary that includes two of them loads it twice; the declarations allow
//! `clippy::duplicate_mod` for that reason.

use std::fs::DirBuilder;
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;

/// Creates `path` and its missing parents, each `0755`: every fixture directory
/// that is not a per-run scratch root. Deployment fixtures are `0755` too, because
/// the view uids a dropped boot runs as must traverse them.
pub fn create_dirs(path: &Path) -> io::Result<()> {
    with_mode(0o755, path)
}

/// Creates `path` and its missing parents, each `0700`. The criterion is who has
/// to reach the directory: use it for a per-run scratch root that only the test's
/// own uid traverses, one made for a single run and never read by another user or
/// by a dropped view uid. Anything a boot, a handoff's ancestor walk or another uid
/// must reach is `create_dirs`, even when a test later chmods it.
pub fn create_private_dirs(path: &Path) -> io::Result<()> {
    with_mode(0o700, path)
}

fn with_mode(mode: u32, path: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(mode).create(path)
}
