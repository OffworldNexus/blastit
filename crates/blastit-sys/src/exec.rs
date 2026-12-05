//! `execve`, `execveat` by descriptor, and the path init re-executes itself from.

use std::ffi::{CStr, CString};
use std::io;
use std::os::fd::{AsRawFd, BorrowedFd};
use std::path::Path;
use std::ptr;

use crate::Error;

/// The path init re-executes itself from when it crosses the `execve` barrier.
///
/// The address space is replaced, so nothing a secret was ever written to
/// survives, and PID 1 stays PID 1 with dbproxy still its child (§4).
pub fn exe_path() -> &'static Path {
    Path::new("/proc/self/exe")
}

/// Replace this process image with `path`, with exactly `argv` and `env`.
///
/// On success this never returns. On failure it returns the `errno`, and the
/// caller is still the old process — which for init means "exit non-zero": a
/// half-started sandbox is worse than a crash loop the platform can see (§4).
///
/// `env` becomes `envp` verbatim. An **empty** slice produces an **empty**
/// environment, not an inherited one: dbproxy is started that way, so its
/// `/proc/<pid>/environ` is empty and the credentials it needs arrive over
/// `secrets.pipe` instead (§4). Each entry is rendered as `key=value`; a key
/// that is empty or contains `=`, or a key or value containing a NUL byte, is
/// rejected with [`Error::InvalidEnv`] before anything is executed.
///
/// `argv` is passed as given, with no implicit `argv[0]`; callers pass at least
/// one argument.
///
/// # What this call needs from its caller
///
/// * **It allocates.** Building the `argv` and `envp` pointer arrays means
///   `Vec`s, so this may only be called in a child of a process that was
///   single-threaded at `fork` time: in a child forked from a multi-threaded
///   process, taking a lock that another thread held at fork time deadlocks
///   forever. That is the same rule that makes init single-threaded at every
///   `fork()` (§2.1), and it is why the C1b binary forks only from init.
/// * **`execve` keeps the signal mask.** Handlers are reset to their default
///   dispositions, but a blocked signal stays blocked across the `execve`, and
///   so does an ignored one. A child that inherited init's `signalfd` mask must
///   put it back itself, with
///   [`restore_signal_mask_in_child`](crate::restore_signal_mask_in_child),
///   before calling this — otherwise the new program starts with `SIGCHLD`,
///   `SIGTERM`, `SIGINT` and `SIGHUP` blocked and no handler for them.
/// * It does not touch descriptors. Whatever a child means to inherit is
///   arranged before the call (`dup_onto`, `close_fds_except`), because the
///   descriptors without `FD_CLOEXEC` are exactly the ones that survive.
pub fn exec(path: &CStr, argv: &[CString], env: &[(String, String)]) -> io::Error {
    let mut argv_ptrs: Vec<*const libc::c_char> = Vec::with_capacity(argv.len() + 1);
    for arg in argv {
        argv_ptrs.push(arg.as_ptr());
    }
    argv_ptrs.push(ptr::null());

    let env_strings = match render_env(env) {
        Ok(strings) => strings,
        Err(err) => return err,
    };
    let mut env_ptrs: Vec<*const libc::c_char> = Vec::with_capacity(env_strings.len() + 1);
    for value in &env_strings {
        env_ptrs.push(value.as_ptr());
    }
    env_ptrs.push(ptr::null());

    // SAFETY: `path` is a valid NUL-terminated C string; `argv_ptrs` and
    // `env_ptrs` are NUL-terminated arrays of valid pointers to the `CString`s
    // above, which are alive for the duration of the call. `execve` reads them
    // and either replaces the image or returns.
    unsafe {
        libc::execve(path.as_ptr(), argv_ptrs.as_ptr(), env_ptrs.as_ptr());
    }
    io::Error::last_os_error()
}

/// Renders `env` as the `key=value` strings `envp` is made of, refusing a key that
/// is empty or holds `=`, and a key or value that holds a NUL byte, before
/// anything is executed.
fn render_env(env: &[(String, String)]) -> Result<Vec<CString>, io::Error> {
    let mut env_strings: Vec<CString> = Vec::with_capacity(env.len());
    for (index, (key, value)) in env.iter().enumerate() {
        let reason = if key.is_empty() {
            Some("the variable name is empty")
        } else if key.contains('=') {
            Some("the variable name contains `=`")
        } else if key.as_bytes().contains(&0) {
            Some("the variable name contains a NUL byte")
        } else if value.as_bytes().contains(&0) {
            Some("the value contains a NUL byte")
        } else {
            None
        };
        if let Some(reason) = reason {
            return Err(Error::InvalidEnv { index, reason }.into());
        }
        let mut entry = Vec::with_capacity(key.len() + value.len() + 2);
        entry.extend_from_slice(key.as_bytes());
        entry.push(b'=');
        entry.extend_from_slice(value.as_bytes());
        match CString::new(entry) {
            Ok(entry) => env_strings.push(entry),
            Err(_) => {
                return Err(Error::InvalidEnv {
                    index,
                    reason: "the entry contains a NUL byte",
                }
                .into());
            }
        }
    }
    Ok(env_strings)
}

/// Replace this process image with the program the open descriptor `fd` names:
/// `execveat(fd, "", argv, envp, AT_EMPTY_PATH)`, with `env` rendered as in [`exec`].
///
/// No path is resolved at the exec, so the inode that was checked when `fd` was
/// opened is the inode that runs, whatever happens to its name afterwards
/// (`ADR-0018` point 1). On success this never returns; on failure it returns the
/// `errno` (`EACCES` for a file that is not executable, `ENOEXEC` for one that is
/// not a program) and the caller is still the old process.
///
/// The same caller contract as [`exec`] applies: it allocates, so it is called in
/// a child of a process that was single-threaded at `fork` time, and it does not
/// touch descriptors or the signal mask. An ELF image is the supported program: a
/// `#!` script cannot be started from a close-on-exec descriptor, because the
/// interpreter would be handed a `/dev/fd/<n>` name that is closed by then.
pub fn exec_fd(fd: BorrowedFd<'_>, argv: &[CString], env: &[(String, String)]) -> io::Error {
    match render_env(env) {
        Ok(envp) => execveat_fd(fd, argv, &envp),
        Err(err) => err,
    }
}

/// [`exec_fd`] for an `envp` that is already rendered: the one place the
/// `execveat` system call is made.
pub fn execveat_fd(fd: BorrowedFd<'_>, argv: &[CString], envp: &[CString]) -> io::Error {
    let mut argv_ptrs: Vec<*const libc::c_char> = argv.iter().map(|arg| arg.as_ptr()).collect();
    argv_ptrs.push(ptr::null());
    let mut env_ptrs: Vec<*const libc::c_char> = envp.iter().map(|entry| entry.as_ptr()).collect();
    env_ptrs.push(ptr::null());
    // It goes through `libc::syscall` rather than the `libc::execveat` wrapper
    // because that wrapper is declared **only** for glibc
    // (`libc-0.2.190/src/unix/linux_like/linux/gnu/mod.rs:1205`); there is no
    // `execveat` in the musl module, which is what left every
    // `*-unknown-linux-musl` build uncompilable. The syscall *number* is declared
    // for both libcs (`SYS_execveat` is 322 on x86_64 and 281 on aarch64), and
    // `AT_EMPTY_PATH` is the shared `0x1000` (`include/uapi/linux/fcntl.h`), so one
    // code path serves both libcs with no `cfg(target_env)` fork.
    //
    // Every argument is widened to `c_long`: `syscall` is C-variadic and the libc
    // reads each one back as `long`, so passing a `c_int` would leave the upper
    // half of the argument register unspecified.
    //
    // SAFETY: `argv_ptrs` and `env_ptrs` are NUL-terminated arrays of pointers into
    // `argv`/`envp`, all alive for the call; `fd` is a borrowed, open descriptor,
    // and `c""` is the empty path `AT_EMPTY_PATH` requires. The kernel reads the
    // arrays and either replaces the image or returns.
    unsafe {
        libc::syscall(
            libc::SYS_execveat,
            fd.as_raw_fd() as libc::c_long,
            c"".as_ptr(),
            argv_ptrs.as_ptr(),
            env_ptrs.as_ptr(),
            libc::AT_EMPTY_PATH as libc::c_long,
        );
    }
    io::Error::last_os_error()
}
