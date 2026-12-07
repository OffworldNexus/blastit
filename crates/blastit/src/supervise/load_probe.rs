//! The load probe (#513): a reload's save is checked before any view is drained.
//!
//! A save that makes the app raise or never finish loading used to be found by the
//! replacement image, after the old views had gone, and that failure ended `blastit
//! dev`. Now a throwaway `blastit --role=load-probe` child loads the app first, while
//! the old topology keeps serving. Its end decides: a clean exit that printed
//! [`LOADED`] lets the cycle drain as it always did; a refusal ([`REFUSED`] with its
//! sentence on stderr), a clean exit without [`LOADED`] (the app ended the process
//! while it loaded) and a signal (the app crashed while it loaded) refuse the save with
//! one warning and drain nothing. Any other end is inconclusive and drains as it
//! always did, so a probe bug never refuses a good save. The probe's clock is the
//! supervisor's: `load_limit`, the limit the boot's own watchdog uses, after which the
//! probe is killed and the save refused.

use std::os::fd::{AsFd, OwnedFd};
use std::path::PathBuf;
use std::time::Duration;

#[cfg(feature = "python")]
use std::ffi::CString;
#[cfg(feature = "python")]
use std::os::fd::{AsRawFd, BorrowedFd, RawFd};

use blastit_events::ReloadReason;
use blastit_manifest::Manifest;
#[cfg(feature = "python")]
use blastit_sys::SignalMask;
use blastit_sys::{ExitStatus, Pid, Signal};
use rustix::io::Errno;

use crate::child::Deadline;

#[cfg(feature = "python")]
use super::ReloadSource;
use super::Supervisor;

/// The probe's exit status when the app did not load: its one sentence is on stderr.
pub(crate) const REFUSED: i32 = 3;

/// The last stderr line of a probe whose app loaded: written once `embed` returns, and
/// then the probe exits `0`. A clean exit without it is the app ending the process at
/// import, which refuses the save.
pub(crate) const LOADED: &str = "blastit: the Python app loaded";

/// How much of the probe's stderr is kept: its tail. The sentence (or [`LOADED`]) is
/// its last line, and a probe that writes without end must not block on a full pipe.
const STDERR_CAP: usize = 8 * 1024;

/// The sentence for a probe that refused but left no line behind.
const SILENT_REFUSAL: &str = "the Python app did not load, so the save was not applied";

/// A save a probe is checking: everything `start_cycle` validated, kept until the app
/// is known to load (or not).
pub(super) struct Pending {
    pub(super) since: u128,
    pub(super) manifest_text: String,
    pub(super) manifest: Manifest,
    pub(super) files: Vec<PathBuf>,
    pub(super) reason: ReloadReason,
    pub(super) retried: bool,
}

/// A running probe: the child, its stderr (non-blocking), its clock and the save it
/// decides for. A build without `python` never starts one.
#[cfg_attr(not(feature = "python"), allow(dead_code))]
pub(super) struct LoadProbe {
    pub(super) pid: Pid,
    /// `Some` once the child was reaped; its status decides the save.
    pub(super) exited: Option<ExitStatus>,
    stderr: OwnedFd,
    captured: Vec<u8>,
    deadline: Deadline,
    limit: Duration,
    pending: Pending,
}

impl Supervisor<'_> {
    /// Asks a probe whether the app loads, and drains the cycle only after an answer
    /// that allows it. A save that arrives while a probe runs replaces that probe: the
    /// newer save wins. Without `python` no probe ever starts, and the save drains.
    pub(super) fn probe_or_drain(&mut self, pending: Pending) {
        self.drop_probe();
        match self.spawn_probe() {
            Some((pid, stderr, limit)) => {
                self.probe = Some(LoadProbe {
                    pid,
                    exited: None,
                    stderr,
                    captured: Vec::new(),
                    deadline: Deadline::after(limit),
                    limit,
                    pending,
                });
            }
            None => self.drain_cycle(pending),
        }
    }

    /// Spawns the probe when this boot can: a build with an interpreter, a pinned
    /// runtime, and the descriptors a reload re-execs with. Returns the child, its
    /// stderr and its clock; `None` (the save drains at once, as it always did) when
    /// there is no such boot or the spawn fails.
    #[cfg(feature = "python")]
    fn spawn_probe(&self) -> Option<(Pid, OwnedFd, Duration)> {
        let source = self.reload_source.as_ref()?;
        let (lib, shim) = self.adoption.as_ref()?.py_fds.as_ref()?;
        self.runtime.as_ref()?;
        let (pid, stderr) = spawn(source, (lib.as_raw_fd(), shim.as_raw_fd()), self.mask).ok()?;
        Some((pid, stderr, source.load_limit))
    }

    /// A build without `python` has no interpreter to load an app with: no probe.
    #[cfg(not(feature = "python"))]
    fn spawn_probe(&self) -> Option<(Pid, OwnedFd, Duration)> {
        None
    }

    /// Ends and forgets the running probe, if any: its answer is no longer wanted. The
    /// probe leads its own process group (`prepare_child`), so the app's helpers go with
    /// it, and `end_probe` reaps it (#516).
    pub(super) fn drop_probe(&mut self) {
        if let Some(probe) = self.probe.take()
            && probe.exited.is_none()
        {
            let _ = blastit_sys::end_probe(probe.pid, Duration::ZERO);
        }
    }

    /// Ends the running probe's process group, reaping the probe, and leaves the entry
    /// in place: only for a caller that is leaving init, or has dropped the probe
    /// already. The entry's pid is no longer signalled after this (#516).
    pub(super) fn end_live_probe(&self) {
        if let Some(probe) = self.probe.as_ref().filter(|probe| probe.exited.is_none()) {
            let _ = blastit_sys::end_probe(probe.pid, Duration::ZERO);
        }
    }

    /// `signal` to the running probe, while it is still alive.
    pub(super) fn signal_probe(&self, signal: Signal) {
        if let Some(probe) = self.probe.as_ref().filter(|probe| probe.exited.is_none()) {
            let _ = blastit_sys::kill(probe.pid, signal);
        }
    }

    /// Moves the probe along: reads what it wrote, then acts once it has ended, or
    /// kills it and refuses the save when its clock has run out.
    pub(super) fn progress_probe(&mut self) {
        let Some(probe) = self.probe.as_mut() else {
            return;
        };
        probe.capture();
        if probe.exited.is_none() {
            if !probe.deadline.expired() {
                return;
            }
            let limit = probe.limit;
            self.drop_probe();
            self.refuse_save(&blastit_sys::not_loaded_refusal("Python app", limit));
            return;
        }
        let Some(LoadProbe {
            exited,
            captured,
            pending,
            ..
        }) = self.probe.take()
        else {
            return;
        };
        match exited {
            Some(ExitStatus::Code(0)) if last_line(&captured).as_deref() == Some(LOADED) => {
                self.drain_cycle(pending);
            }
            Some(ExitStatus::Code(0)) => {
                self.refuse_save("the Python app ended the process while it was loading");
            }
            Some(ExitStatus::Code(REFUSED)) => {
                let sentence = last_line(&captured).unwrap_or_else(|| SILENT_REFUSAL.to_string());
                self.refuse_save(&sentence);
            }
            Some(ExitStatus::Signal(signal)) => self.refuse_save(&format!(
                "the Python app crashed while loading (killed by signal {signal})"
            )),
            // Exit 1 (the probe could not start the app's import at all) or 127 (the
            // probe did not exec): the probe itself failed, which says nothing about the
            // app. Drain as it always did.
            _ => self.drain_cycle(pending),
        }
    }

    /// Refuses the save a probe checked, and says why. Every warning a probe produces is
    /// built here, so they all end alike: the last working version still serves, and the
    /// next save that loads is the one applied.
    fn refuse_save(&self, sentence: &str) {
        self.warn(format!(
            "{sentence}; the last working version still serves, and the next save that loads is applied"
        ));
    }
}

impl LoadProbe {
    /// Reads what the probe has written so far, keeping the last [`STDERR_CAP`] bytes.
    fn capture(&mut self) {
        let mut buffer = [0u8; 4096];
        loop {
            match rustix::io::read(self.stderr.as_fd(), &mut buffer) {
                Ok(0) | Err(Errno::AGAIN) => return,
                Ok(read) => {
                    self.captured.extend_from_slice(&buffer[..read]);
                    let excess = self.captured.len().saturating_sub(STDERR_CAP);
                    self.captured.drain(..excess);
                }
                Err(Errno::INTR) => {}
                Err(_) => return,
            }
        }
    }
}

/// The last line of `captured` that has text on it: the probe's sentence, or
/// [`LOADED`].
fn last_line(captured: &[u8]) -> Option<String> {
    String::from_utf8_lossy(captured)
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .map(str::to_string)
}

/// Forks and execs the probe. Its argument vector, environment and descriptors are all
/// built before the fork, so the child only renames descriptors and execs. The
/// configuration document travels in a sealed memory file, rewound before the fork, so
/// the child reads it whole without a reader racing a pipe. Returns the child and the
/// non-blocking read end of its stderr.
#[cfg(feature = "python")]
fn spawn(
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
#[cfg(feature = "python")]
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
