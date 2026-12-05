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
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

/// Directory creation with an explicit mode (see `mkdir.rs`).
#[path = "mkdir.rs"]
#[allow(clippy::duplicate_mod, dead_code)]
mod mkdir;

/// How long a refused exec may keep answering `ETXTBSY` before the error is real.
const BUSY_DEADLINE: Duration = Duration::from_secs(5);
/// How long a denied `/proc/<pid>/syscall` read is tolerated before it is a
/// host that forbids it.
const DENIED_GRACE: Duration = Duration::from_secs(2);
/// The pause between two `ETXTBSY` attempts.
const BUSY_PAUSE: Duration = Duration::from_millis(10);

/// The coverage runtime's profile sink. `make coverage` sets it on the test
/// process; a spawn that `env_clear()`s must hand it on, or the instrumented
/// child writes `default_*.profraw` into its working directory and nothing it
/// ran is measured.
const PROFILE_FILE: &str = "LLVM_PROFILE_FILE";

/// Copies each of `names`, and the coverage profile sink, from this process's
/// environment into `command` when set: the one way a scrubbed spawn keeps
/// what the run needs. An unset name is left unset.
pub fn inherit<'a>(command: &'a mut Command, names: &[&str]) -> &'a mut Command {
    for name in names.iter().copied().chain([PROFILE_FILE]) {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command
}

/// `Command::output`, retried while the exec is refused with `ETXTBSY`.
pub fn output(command: &mut Command) -> std::io::Result<Output> {
    retrying_busy(|| command.output())
}

/// `Command::spawn`, retried while the exec is refused with `ETXTBSY`. The
/// caller keeps the child.
pub fn spawn(command: &mut Command) -> std::io::Result<Child> {
    retrying_busy(|| command.spawn())
}

/// Waits until `child` is blocked in a sleep syscall, then returns `true`. The
/// binaries under test sleep only between two refused execs (their `ETXTBSY`
/// retry), so this is the observable "it was refused and is retrying" event a
/// test releases a held shim on, never a fixed delay. Returns `false` if the
/// child exits first (an unfixed binary gives up on the first refusal) or never
/// sleeps within `within`; that is a timeout, not a delay a fixed tree waits for.
///
/// The kernel gates `/proc/<pid>/syscall` behind the ptrace access a parent has
/// to its own child (`kernel.yama.ptrace_scope` 0 or 1); a host that refuses it
/// fails the test with that reason, not a false "never retried".
pub fn wait_until_sleeping(child: &mut Child, within: Duration) -> bool {
    let deadline = Instant::now() + within;
    let mut denied_since = None;
    while Instant::now() < deadline {
        if child.try_wait().expect("poll the binary").is_some() {
            return false;
        }
        match is_sleeping(child.id()) {
            Ok(true) => return true,
            Ok(false) => denied_since = None,
            // Right after `exec` the kernel answers `EACCES` for a moment (the
            // new image is not yet inspectable); only a denial that lasts is a
            // host that forbids the read.
            Err(err) => {
                let since = *denied_since.get_or_insert_with(Instant::now);
                assert!(
                    since.elapsed() < DENIED_GRACE,
                    "this host denies reading /proc/{}/syscall of the test's own child ({err}); \
                     the test needs kernel.yama.ptrace_scope <= 1 and no ptrace-blocking sandbox",
                    child.id()
                );
            }
        }
        std::thread::yield_now();
    }
    false
}

/// Whether process `pid` is in `nanosleep` / `clock_nanosleep` right now (the
/// first field of `/proc/<pid>/syscall` is the syscall number). `Err` is a
/// denied read; a process that already exited is `Ok(false)`.
fn is_sleeping(pid: u32) -> std::io::Result<bool> {
    let line = match std::fs::read_to_string(format!("/proc/{pid}/syscall")) {
        Ok(line) => line,
        Err(err) if err.kind() == ErrorKind::PermissionDenied => return Err(err),
        Err(_) => return Ok(false),
    };
    let number = line
        .split_whitespace()
        .next()
        .and_then(|number| number.parse::<i64>().ok());
    Ok(number == Some(libc::SYS_nanosleep) || number == Some(libc::SYS_clock_nanosleep))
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

/// The interpreter `uv python find --no-project <version>` names, when that is a
/// file. The env-var overrides and the fallbacks are the caller's.
pub fn uv_find(version: &str) -> Option<PathBuf> {
    let output = Command::new("uv")
        .args(["python", "find", "--no-project", version])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let path = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim().to_owned());
    path.is_file().then_some(path)
}

/// Creates the parent directories of `path`, if it has any, each `0755`.
pub fn create_parent(path: &Path) {
    if let Some(parent) = path.parent() {
        mkdir::create_dirs(parent)
            .unwrap_or_else(|err| panic!("create {}: {err}", parent.display()));
    }
}

fn set_executable(path: &Path) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
        .unwrap_or_else(|err| panic!("make {} executable: {err}", path.display()));
}
