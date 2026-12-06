//! `blastit_sys::exec_fd`: a program is started from an open descriptor, never
//! from a name that can be swapped (`ADR-0018` point 1).
//!
//! `harness = false` (see `Cargo.toml`): `fork` refuses a multi-threaded process
//! and libtest runs every test on a thread, so this file is its own runner and
//! forks from the one main thread.
//!
//! * `the_inode_that_was_opened_is_the_one_that_runs`: a program is opened, a
//!   different program is renamed over its name, and the child that execs the
//!   descriptor still runs the first one.
//! * `a_descriptor_that_cannot_be_executed_is_an_error`: a file with no execute
//!   bit, a directory and a file that is no program come back as `EACCES` and
//!   `ENOEXEC`, and the caller is still the old process: no panic, no abort.
//! * `an_environment_that_cannot_be_rendered_is_refused_before_exec`: a name with
//!   `=` is refused by name, and nothing is executed.

use std::ffi::{CStr, CString};
use std::fs::{self, File};
use std::os::fd::AsFd;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use blastit_sys::{ExitStatus, Fork, exec_fd, fork};

/// The exit code the child uses when `exec_fd` returned: it can never be the
/// code of `true` (0) or `false` (1).
const EXEC_FAILED: i32 = 97;

/// The exit code a child uses when a bad environment got as far as the kernel.
const REACHED_KERNEL: i32 = 96;

type Case = (&'static str, fn() -> Result<(), String>);

const CASES: &[Case] = &[
    (
        "the_inode_that_was_opened_is_the_one_that_runs",
        the_inode_that_was_opened_is_the_one_that_runs,
    ),
    (
        "a_descriptor_that_cannot_be_executed_is_an_error",
        a_descriptor_that_cannot_be_executed_is_an_error,
    ),
    (
        "an_environment_that_cannot_be_rendered_is_refused_before_exec",
        an_environment_that_cannot_be_rendered_is_refused_before_exec,
    ),
];

fn main() -> ExitCode {
    let mut failed = 0;
    for (name, case) in CASES {
        match case() {
            Ok(()) => println!("ok   {name}"),
            Err(reason) => {
                println!("FAIL {name}: {reason}");
                failed += 1;
            }
        }
    }
    if failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// A fresh directory for one case.
fn scratch(name: &str) -> Result<PathBuf, String> {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("exec-fd-{name}"));
    #[expect(
        clippy::disallowed_methods,
        reason = "a fixed-name fixture under CARGO_TARGET_TMPDIR, replaced before each run: a cache keyed by case name, not a per-run scratch tree"
    )]
    let _ = fs::remove_dir_all(&dir);
    blastit_testkit::fs::create_dirs(&dir)
        .map_err(|err| format!("create {}: {err}", dir.display()))?;
    Ok(dir)
}

/// A copy of the system program `source` at `dest`, executable.
fn copy_program(source: &str, dest: &Path) -> Result<(), String> {
    fs::copy(source, dest).map_err(|err| format!("copy {source}: {err}"))?;
    fs::set_permissions(dest, fs::Permissions::from_mode(0o755))
        .map_err(|err| format!("chmod {}: {err}", dest.display()))
}

fn argv(name: &CStr) -> Vec<CString> {
    vec![name.to_owned()]
}

fn the_inode_that_was_opened_is_the_one_that_runs() -> Result<(), String> {
    let dir = scratch("swap")?;
    let program = dir.join("program");
    copy_program("/usr/bin/true", &program)?;
    // Pinned: this is the file the exec must run.
    let pinned = File::open(&program).map_err(|err| format!("open the program: {err}"))?;
    // The name is now a different program, which exits 1 instead of 0.
    let other = dir.join("other");
    copy_program("/usr/bin/false", &other)?;
    fs::rename(&other, &program).map_err(|err| format!("swap the name: {err}"))?;

    let pid = match fork().map_err(|err| format!("fork: {err}"))? {
        Fork::Parent(pid) => pid,
        Fork::Child => {
            let err = exec_fd(pinned.as_fd(), &argv(c"program"), &[]);
            let _ = err;
            std::process::exit(EXEC_FAILED);
        }
    };
    let raw =
        rustix::process::Pid::from_raw(pid.as_raw()).ok_or("the child pid is not positive")?;
    let (_, status) = rustix::process::waitpid(Some(raw), rustix::process::WaitOptions::empty())
        .map_err(|err| format!("waitpid: {err}"))?
        .ok_or("the child did not end")?;
    match ExitStatus::from_raw(status.as_raw()) {
        Some(ExitStatus::Code(0)) => Ok(()),
        Some(ExitStatus::Code(1)) => {
            Err("the swapped-in program ran: the exec resolved the name again".to_owned())
        }
        other => Err(format!("the child ended with {other:?}")),
    }
}

fn a_descriptor_that_cannot_be_executed_is_an_error() -> Result<(), String> {
    let dir = scratch("denied")?;

    // No execute bit: `EACCES`.
    let plain = dir.join("plain");
    copy_program("/usr/bin/true", &plain)?;
    fs::set_permissions(&plain, fs::Permissions::from_mode(0o644)).map_err(|e| e.to_string())?;
    let file = File::open(&plain).map_err(|err| err.to_string())?;
    expect_errno(
        exec_fd(file.as_fd(), &argv(c"plain"), &[]),
        libc::EACCES,
        "a file with no execute bit",
    )?;

    // A directory: `EACCES`.
    let directory = File::open(&dir).map_err(|err| err.to_string())?;
    expect_errno(
        exec_fd(directory.as_fd(), &argv(c"dir"), &[]),
        libc::EACCES,
        "a directory",
    )?;

    // Executable but no program (no ELF header, no `#!`): `ENOEXEC`.
    let text = dir.join("text");
    fs::write(&text, "not a program\n").map_err(|err| err.to_string())?;
    fs::set_permissions(&text, fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
    let file = File::open(&text).map_err(|err| err.to_string())?;
    expect_errno(
        exec_fd(file.as_fd(), &argv(c"text"), &[]),
        libc::ENOEXEC,
        "a file that is no program",
    )
}

fn an_environment_that_cannot_be_rendered_is_refused_before_exec() -> Result<(), String> {
    let dir = scratch("env")?;
    let program = dir.join("program");
    copy_program("/usr/bin/true", &program)?;
    let file = File::open(&program).map_err(|err| err.to_string())?;
    for bad in [
        ("A=B".to_owned(), "x".to_owned()),
        (String::new(), "x".to_owned()),
        ("NAME".to_owned(), "a\0b".to_owned()),
    ] {
        // Each case runs in a child: if the refusal regressed, the exec replaces
        // that child (`true` exits 0), and this runner is never replaced.
        let code = exit_code_of(|| {
            let err = exec_fd(file.as_fd(), &argv(c"program"), std::slice::from_ref(&bad));
            // A refusal names no errno; a bad environment that reached the kernel does.
            if err.raw_os_error().is_some() {
                REACHED_KERNEL
            } else {
                EXEC_FAILED
            }
        })?;
        if code != EXEC_FAILED {
            return Err(format!(
                "{bad:?}: the child ended with {code}, expected the refusal ({EXEC_FAILED}); \
                 {REACHED_KERNEL} means the kernel saw it"
            ));
        }
    }
    Ok(())
}

/// Runs `child` in a forked process and returns its exit code: `child`'s return
/// value is the code, and the child never returns into this runner.
fn exit_code_of(child: impl FnOnce() -> i32) -> Result<i32, String> {
    let pid = match fork().map_err(|err| format!("fork: {err}"))? {
        Fork::Parent(pid) => pid,
        Fork::Child => std::process::exit(child()),
    };
    let raw =
        rustix::process::Pid::from_raw(pid.as_raw()).ok_or("the child pid is not positive")?;
    let (_, status) = rustix::process::waitpid(Some(raw), rustix::process::WaitOptions::empty())
        .map_err(|err| format!("waitpid: {err}"))?
        .ok_or("the child did not end")?;
    match ExitStatus::from_raw(status.as_raw()) {
        Some(ExitStatus::Code(code)) => Ok(code),
        other => Err(format!("the child ended with {other:?}")),
    }
}

fn expect_errno(err: std::io::Error, errno: i32, what: &str) -> Result<(), String> {
    if err.raw_os_error() == Some(errno) {
        Ok(())
    } else {
        Err(format!("{what}: expected errno {errno}, got {err}"))
    }
}
