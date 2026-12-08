//! The `--role=load-probe` child (#513): loads the application once, in a throwaway
//! process, so `blastit dev` learns that a save makes it raise or never finish before
//! any view is drained.
//!
//! The probe answers with its exit status and its last stderr line: `0` with
//! [`crate::supervise::load_probe::LOADED`] when the app loaded, `3`
//! ([`crate::supervise::load_probe::REFUSED`]) with the one sentence when it did not.
//! A clean exit without the marker, and a signal, are refusals too (the app ended the
//! process or crashed while loading). Exit `1` (the probe itself could not start the
//! import) and `127` (it did not exec) are inconclusive, and the supervisor carries on
//! as it always did. The probe has no watchdog and no listener: the supervisor that
//! spawned it holds the clock and kills it at the limit.

use std::os::fd::RawFd;

use blastit_events::Level;
use blastit_term::blocks::plain;
use blastit_term::out::Out;

use crate::config::LogFormat;
use crate::logs::{Colour, Emitter};
use crate::supervise::load_probe::{LOADED, REFUSED};

use super::adopt::{adopt_py_fds, read_config};
use super::load::{self, Inputs};

/// Loads the application named by the configuration document on `config_fd`, through
/// the pinned `lib` and `shim` descriptors, and exits with the outcome. Never returns.
/// A refusal of the probe itself is written through `out`.
pub fn run(config_fd: RawFd, lib: RawFd, shim: RawFd, out: &Out) -> ! {
    // The probe loads with `dev: true`, which skips the visibility gate. That gate
    // exists for the root boot, so a probe never runs as root.
    if rustix::process::geteuid().as_raw() == 0 {
        let refusal = plain(
            "the load probe refused to run as root: it runs only for `blastit dev`",
            None,
            None,
        );
        out.stderr(&refusal.render(out.stderr_caps()));
        exit(1)
    }
    // Its stdout is `/dev/null`, so this emitter writes nothing a reader sees.
    let emitter = Emitter::stdout(LogFormat::Json, Level::Error, Colour::PLAIN);
    let config = read_config(&emitter, None, config_fd).config;
    let pair = match adopt_py_fds(&config, None, Some(lib), Some(shim)) {
        Ok(Some(pair)) => pair,
        Ok(None) => exit(1),
        Err(message) => {
            out.stderr(&plain(&message, None, None).render(out.stderr_caps()));
            exit(1)
        }
    };
    let inputs = Inputs {
        config: &config,
        routes: 0,
        emitter: &emitter,
        dev: true,
        report_fd: -1,
        memory: None,
        announce: false,
        watch: None,
    };
    match load::embed(&inputs, &pair) {
        Ok(loaded) => {
            // Never finalised: the process ends here, and the runtime is not freed.
            std::mem::forget(loaded);
            eprintln!("{LOADED}");
            exit(0)
        }
        Err(refusal) => {
            // One line, so the supervisor can take the sentence as the last line.
            let line = refusal
                .sentence()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            eprintln!("{line}");
            exit(REFUSED)
        }
    }
}

/// Ends the probe with `code`, flushing coverage first and running no handler: the
/// interpreter may hold the GIL, and it is never finalised.
fn exit(code: i32) -> ! {
    crate::coverage::flush();
    // SAFETY: the probe is exiting; `_exit` runs no handler and cannot deadlock.
    unsafe { libc::_exit(code) }
}
