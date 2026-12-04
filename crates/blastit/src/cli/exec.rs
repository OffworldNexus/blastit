//! §4 step 6: replace this image with the verified one.
//!
//! `handoff::verify` has already checked the two descriptors; this module only
//! starts them. A busy file is retried by the caller (`busy::retry_while_busy`).

use std::env;
use std::ffi::{CString, OsStr};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::FileExt;
use std::ptr;

use super::handoff::{DONE, Verified};

/// `arguments` is the whole command line as this process received it — `dev`,
/// `--json`, … with no program name — and the project's own script becomes
/// `argv[0]`, so a `#!` script keeps `$0` and an ELF image keeps its own name.
///
/// Never returns on success. Everything this needs — `argv`, `envp`, the
/// finished strings, and both descriptors — outlives the call, which is the
/// whole contract of `execve`.
pub(super) fn exec_verified(verified: &Verified, arguments: &[String]) -> io::Error {
    let mut magic = [0u8; 4];
    match verified.bin.read_at(&mut magic, 0) {
        Ok(read) if read == magic.len() => {}
        Ok(_) => {
            return io::Error::new(
                io::ErrorKind::InvalidData,
                "it is too short to be a program",
            );
        }
        Err(err) => return err,
    }
    let Ok(argv0) = CString::new(OsStr::new(&verified.path).as_bytes()) else {
        return io::Error::new(io::ErrorKind::InvalidInput, "the path contains a NUL byte");
    };
    let mut argv: Vec<CString> = Vec::with_capacity(arguments.len() + 1);
    argv.push(argv0);
    for argument in arguments {
        match CString::new(argument.as_bytes()) {
            Ok(argument) => argv.push(argument),
            Err(_) => {
                return io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "an argument contains a NUL byte",
                );
            }
        }
    }
    let entries = environment();
    let mut argv_ptrs: Vec<*mut libc::c_char> =
        argv.iter().map(|arg| arg.as_ptr().cast_mut()).collect();
    argv_ptrs.push(ptr::null_mut());
    let mut env_ptrs: Vec<*mut libc::c_char> = entries
        .iter()
        .map(|entry| entry.as_ptr().cast_mut())
        .collect();
    env_ptrs.push(ptr::null_mut());

    if magic == *b"\x7fELF" {
        // The kernel starts the **verified descriptor** —
        // `execveat(bin_fd, "", …, AT_EMPTY_PATH)` — so the file `fstat`ed above
        // is the file that runs and no path is resolved a second time.
        //
        // It goes through `libc::syscall` rather than the `libc::execveat`
        // wrapper because that wrapper is declared **only** for glibc
        // (`libc-0.2.190/src/unix/linux_like/linux/gnu/mod.rs:1205`); there is
        // no `execveat` in the musl module, which is what left every
        // `*-unknown-linux-musl` build of this crate uncompilable. The syscall
        // *number* is declared for both libcs (`…/musl/b64/x86_64/mod.rs:490`
        // and `…/musl/b64/aarch64/mod.rs:566`: `SYS_execveat` is 322 and 281),
        // and `AT_EMPTY_PATH` is the shared `…/linux_like/mod.rs:1218` `0x1000`
        // (`include/uapi/linux/fcntl.h`), so one code path serves both libcs
        // with no `cfg(target_env)` fork.
        //
        // Every argument is widened to `c_long`: `syscall` is C-variadic and the
        // libc reads each one back as `long`, so passing a `c_int` would leave
        // the upper half of the argument register unspecified.
        //
        // SAFETY: `argv_ptrs` and `env_ptrs` are NUL-terminated arrays of
        // pointers into `argv`/`entries`, all alive for the call; `bin_fd` is
        // open and refers to the ELF image checked above, and `c""` is the empty
        // path `AT_EMPTY_PATH` requires.
        unsafe {
            libc::syscall(
                libc::SYS_execveat,
                verified.bin.as_raw_fd() as libc::c_long,
                c"".as_ptr(),
                argv_ptrs.as_ptr(),
                env_ptrs.as_ptr(),
                libc::AT_EMPTY_PATH as libc::c_long,
            );
        }
    } else if magic[..2] == *b"#!" {
        let Ok(path) = CString::new(OsStr::new(&verified.path).as_bytes()) else {
            return io::Error::new(io::ErrorKind::InvalidInput, "the path contains a NUL byte");
        };
        // `execve` takes a path, so unlike the ELF branch it resolves the name
        // again. Before every attempt (a busy file is retried for a while) the
        // name must still be the verified file; anything else was never checked
        // and is refused, never run.
        if let Err(err) = verified.names_the_verified_file() {
            return err;
        }
        // SAFETY: the same arrays, and `path` is a NUL-terminated path to the
        // very file whose descriptor was verified; the kernel resolves the
        // interpreter named by the `#!` line. The pointer arrays are the same
        // layout either way (`execve` wants them `*const`).
        unsafe {
            libc::execve(
                path.as_ptr(),
                argv_ptrs.as_ptr().cast::<*const libc::c_char>(),
                env_ptrs.as_ptr().cast::<*const libc::c_char>(),
            );
        }
    } else {
        return io::Error::new(
            io::ErrorKind::InvalidData,
            "it is neither an ELF image nor a `#!` script",
        );
    }
    io::Error::last_os_error()
}

/// The environment the new image gets: this one, plus [`DONE`].
fn environment() -> Vec<CString> {
    let mut entries = Vec::new();
    for (key, value) in env::vars_os() {
        if key == DONE {
            continue;
        }
        let mut entry = key.into_vec();
        entry.push(b'=');
        entry.extend_from_slice(&value.into_vec());
        if let Ok(entry) = CString::new(entry) {
            entries.push(entry);
        }
    }
    if let Ok(entry) = CString::new(format!("{DONE}=1")) {
        entries.push(entry);
    }
    entries
}
