//! §4 step 6: replace this image with the verified one.
//!
//! `handoff::verify` has already checked the two descriptors; this module only
//! starts them. A busy file is retried by the caller (`busy::retry_while_busy`).

use std::ffi::{CString, OsStr, OsString};
use std::io;
use std::os::fd::AsFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::FileExt;
use std::ptr;

use super::environment::Snapshot;
use super::handoff::{DONE, Verified};

/// `arguments` is the whole command line as this process received it — `dev`,
/// `--json`, … with no program name — and the project's own script becomes
/// `argv[0]`, so a `#!` script keeps `$0` and an ELF image keeps its own name.
///
/// Never returns on success. Everything this needs — `argv`, `envp`, the
/// finished strings, and both descriptors — outlives the call, which is the
/// whole contract of `execve`. `snapshot` is the environment the image gets.
pub(super) fn exec_verified(
    verified: &Verified,
    arguments: &[OsString],
    snapshot: &Snapshot,
) -> io::Error {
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
    let entries = environment(snapshot);
    if magic == *b"\x7fELF" {
        // The kernel starts the **verified descriptor** —
        // `execveat(bin_fd, "", …, AT_EMPTY_PATH)` — so the file `fstat`ed above
        // is the file that runs and no path is resolved a second time. The system
        // call is `blastit_sys`'s, the one place it is made.
        return blastit_sys::execveat_fd(verified.bin.as_fd(), &argv, &entries);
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
        let mut argv_ptrs: Vec<*const libc::c_char> = argv.iter().map(|arg| arg.as_ptr()).collect();
        argv_ptrs.push(ptr::null());
        let mut env_ptrs: Vec<*const libc::c_char> =
            entries.iter().map(|entry| entry.as_ptr()).collect();
        env_ptrs.push(ptr::null());
        // SAFETY: the arrays above are NUL-terminated pointers into `argv` and
        // `entries`, alive for the call, and `path` is a NUL-terminated path to the
        // very file whose descriptor was verified; the kernel resolves the
        // interpreter named by the `#!` line.
        unsafe {
            libc::execve(path.as_ptr(), argv_ptrs.as_ptr(), env_ptrs.as_ptr());
        }
    } else {
        return io::Error::new(
            io::ErrorKind::InvalidData,
            "it is neither an ELF image nor a `#!` script",
        );
    }
    io::Error::last_os_error()
}

/// The environment the new image gets: every entry of `snapshot`, byte for byte,
/// without any stale [`DONE`], and exactly one `DONE=1` at the end.
pub(super) fn environment(snapshot: &Snapshot) -> Vec<CString> {
    let mut entries = Vec::new();
    for (key, value) in snapshot.entries() {
        if key == DONE {
            continue;
        }
        let mut entry = key.as_bytes().to_vec();
        entry.push(b'=');
        entry.extend_from_slice(value.as_bytes());
        if let Ok(entry) = CString::new(entry) {
            entries.push(entry);
        }
    }
    if let Ok(entry) = CString::new(format!("{DONE}=1")) {
        entries.push(entry);
    }
    entries
}
