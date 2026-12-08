//! The two shapes the supervisor takes from stage 1 and hands back to a reload cycle: a
//! component's three pipe ends, and what a reload cycle re-execs with (§4.6 step 6).
//! Kept apart from `mod.rs` so the supervisor's own state stays under the line budget.

use std::ffi::CString;
use std::os::fd::OwnedFd;
use std::path::PathBuf;

/// The three pipes one component sends its events and output on.
pub struct ComponentPipes {
    /// The events pipe's read end.
    pub events: OwnedFd,
    /// The stdout pipe's read end.
    pub stdout: OwnedFd,
    /// The stderr pipe's read end.
    pub stderr: OwnedFd,
}

/// What one reload cycle re-execs this image with (§4.6 step 6).
///
/// `config` is the exact byte string stage 0 wrote into `--config-fd` on this
/// image's boot, re-supplied through a fresh pipe; `program` is the stage-1
/// program prefix this image was started with (`/proc/self/cmdline` up to the
/// first `--stage=1` token, or the handover stage 0 recorded), so a wheel
/// re-execs `python -I -m blastit` and a standalone binary re-execs itself —
/// never `/proc/self/exe`, which for a wheel is the interpreter.
#[derive(Clone)]
pub struct ReloadSource {
    /// The configuration document bytes this image received.
    pub config: Vec<u8>,
    /// `argv[0..]` of the stage-1 program, without the stage-1 arguments.
    pub program: Vec<CString>,
    /// `--dev-root`: the runtime root this boot adopted.
    pub dev_root: PathBuf,
    /// `--dev-host`: the address `http` already owns.
    pub dev_host: String,
    /// The load probe's clock: `BLASTIT_PROBE_TIMEOUT_MS`, the limit the boot's own
    /// watchdog uses (#513). Only a build with `python` starts a probe, so only it reads
    /// this.
    #[cfg_attr(not(feature = "python"), allow(dead_code))]
    pub load_limit: std::time::Duration,
}
