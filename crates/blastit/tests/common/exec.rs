//! Executing and writing the files a test fixture makes runnable.
//!
//! A sibling test thread that forks while a fixture's write is open leaves the
//! child holding the file's writable descriptor until that child execs, so an
//! exec of the new file can fail with `ETXTBSY` (`ExecutableFileBusy`) for a
//! moment. A refused exec ran nothing, so [`output`] and [`spawn`] retry that
//! one error until a wall-clock deadline; any other error, and the last
//! attempt's error, is returned unchanged for the caller to report.
//!
//! [`write_executable`], [`copy_executable`] and [`link_running_image`] are how
//! a fixture makes a file it will run: every one of them ends with the file
//! closed and `0755`.
//!
//! Only execs the test process itself issues are covered. A file the binary
//! under test execs (a handoff candidate, a `BLASTIT_PYTHON` shim) is exec'd by
//! that binary, which this module cannot retry.

use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output};
use std::time::{Duration, Instant};

/// How long a refused exec may keep answering `ETXTBSY` before the error is real.
const BUSY_DEADLINE: Duration = Duration::from_secs(5);
/// The pause between two `ETXTBSY` attempts.
const BUSY_PAUSE: Duration = Duration::from_millis(10);

/// `Command::output`, retried while the exec is refused with `ETXTBSY`.
pub fn output(command: &mut Command) -> std::io::Result<Output> {
    retrying_busy(|| command.output())
}

/// `Command::spawn`, retried while the exec is refused with `ETXTBSY`. The
/// caller keeps the child.
pub fn spawn(command: &mut Command) -> std::io::Result<Child> {
    retrying_busy(|| command.spawn())
}

/// Writes `body` to `path` as a `0755` file, creating its parent directories.
pub fn write_executable(path: &Path, body: impl AsRef<[u8]>) {
    create_parent(path);
    std::fs::write(path, body).unwrap_or_else(|err| panic!("write {}: {err}", path.display()));
    set_executable(path);
}

/// Copies `from` to `to` as a `0755` file, creating its parent directories.
pub fn copy_executable(from: &Path, to: &Path) {
    create_parent(to);
    std::fs::copy(from, to)
        .unwrap_or_else(|err| panic!("copy {} to {}: {err}", from.display(), to.display()));
    set_executable(to);
}

/// Makes `link` a hard link to the running image `real`, and returns the path
/// the run must start from. A hard link cannot cross filesystems (`EXDEV`, the
/// `sudo`/container case): then `copy` is the image, a `0755` copy of `real`
/// that `link` hard-links instead.
pub fn link_running_image(real: &Path, link: &Path, copy: &Path) -> PathBuf {
    match std::fs::hard_link(real, link) {
        Ok(()) => real.to_path_buf(),
        Err(err) if err.kind() == ErrorKind::CrossesDevices => {
            copy_executable(real, copy);
            std::fs::hard_link(copy, link).unwrap_or_else(|err| {
                panic!("hard-link {} to {}: {err}", copy.display(), link.display())
            });
            copy.to_path_buf()
        }
        Err(err) => panic!("hard-link {} to {}: {err}", real.display(), link.display()),
    }
}

/// The one retry loop. `attempt` runs again only while it fails with `ETXTBSY`
/// and the deadline has not passed; its last outcome is returned as it is.
fn retrying_busy<T>(mut attempt: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    let deadline = Instant::now() + BUSY_DEADLINE;
    loop {
        let outcome = attempt();
        let busy = matches!(&outcome, Err(err) if err.kind() == ErrorKind::ExecutableFileBusy);
        if !busy || Instant::now() >= deadline {
            return outcome;
        }
        std::thread::sleep(BUSY_PAUSE);
    }
}

fn create_parent(path: &Path) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .unwrap_or_else(|err| panic!("create {}: {err}", parent.display()));
    }
}

fn set_executable(path: &Path) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
        .unwrap_or_else(|err| panic!("make {} executable: {err}", path.display()));
}
