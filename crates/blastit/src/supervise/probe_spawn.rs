//! Forks and execs the Python load probe (#513, `load_probe.rs`): its descriptors, its
//! signal mask and the child's side of the fork. Kept apart from the probe's verdict so
//! `load_probe.rs` stays under the line budget.
#![cfg(feature = "python")]

use std::ffi::CString;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd, RawFd};

use blastit_sys::{Pid, Signal, SignalMask};

use super::ReloadSource;

/// Forks and execs the probe. Its argument vector, environment and descriptors are all
/// built before the fork, so the child only renames descriptors and execs. The
/// configuration document travels in a sealed memory file, rewound before the fork, so
/// the child reads it whole without a reader racing a pipe. Returns the child and the
/// non-blocking read end of its stderr.
pub(super) fn spawn(
    source: &ReloadSource,
    py: (RawFd, RawFd),
    mask: SignalMask,
) -> std::io::Result<(Pid, OwnedFd)> {
    use std::io::Seek as _;

    let mut config =
        std::fs::File::from(blastit_sys::sealed_memfd("blastit-config", &source.config)?);
    config.rewind()?;
    let config = OwnedFd::from(config);
    let (stderr_read, stderr_write) = blastit_sys::pipe()?;
    rustix::fs::fcntl_setfl(&stderr_read, rustix::fs::OFlags::NONBLOCK)
        .map_err(std::io::Error::from)?;
    let null = OwnedFd::from(
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/null")?,
    );
    let mut argv: Vec<CString> = source.program.clone();
    for token in [
        "--role=load-probe".to_string(),
        format!("--config-fd={}", config.as_raw_fd()),
        format!("--py-lib-fd={}", py.0),
        format!("--py-shim-fd={}", py.1),
    ] {
        argv.push(CString::new(token).map_err(std::io::Error::other)?);
    }
    let program = argv
        .first()
        .cloned()
        .ok_or_else(|| std::io::Error::other("the probe's program prefix is empty"))?;
    let env: Vec<(String, String)> = std::env::vars_os()
        .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
        .collect();
    let keep = [config.as_raw_fd(), py.0, py.1];
    match blastit_sys::fork()? {
        blastit_sys::Fork::Child => {
            let ready = prepare_child(&keep, &null, &stderr_write, mask).is_ok();
            if ready {
                let _ = blastit_sys::exec(&program, &argv, &env);
            }
            // SAFETY: the probe could not start; `_exit` runs no handler.
            unsafe { libc::_exit(127) }
        }
        blastit_sys::Fork::Parent(pid) => Ok((pid, stderr_read)),
    }
}

/// The child's side of the fork: its descriptors in the probe's shape, its death tied to
/// the supervisor's (`PR_SET_PDEATHSIG`, so a probe never outlives a dead `blastit`),
/// and the mask every supervised child runs with. Nothing here allocates. The probe
/// changes no uid: it is the caller's, as a `blastit dev` child always is.
fn prepare_child(
    keep: &[RawFd],
    null: &OwnedFd,
    stderr: &OwnedFd,
    mask: SignalMask,
) -> std::io::Result<()> {
    for fd in keep {
        // SAFETY: the number names a descriptor this child inherited from the fork.
        let borrowed = unsafe { BorrowedFd::borrow_raw(*fd) };
        blastit_sys::set_cloexec(borrowed, false)?;
    }
    blastit_sys::dup_onto(null.as_fd(), 0)?;
    blastit_sys::dup_onto(null.as_fd(), 1)?;
    blastit_sys::dup_onto(stderr.as_fd(), 2)?;
    let mut kept = vec![0, 1, 2];
    kept.extend_from_slice(keep);
    blastit_sys::close_fds_except(&kept)?;
    // Its own group, so the supervisor ends everything the app starts with the probe
    // (`end_probe`, #516). No filter is installed in this child, so `setpgid` is allowed.
    blastit_sys::child::set_process_group()?;
    blastit_sys::harden_child(Signal::KILL)?;
    blastit_sys::restore_signal_mask_in_child(mask)
}
