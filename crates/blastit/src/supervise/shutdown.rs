//! The shutdown drain: `SIGTERM`/`SIGINT` → `DRAIN`, then `SIGTERM`, then
//! `SIGKILL`, then exit `0` (§8).

use std::time::Duration;

use blastit_events::{Component, Event, EventKind, Lifecycle};
use blastit_frame::Ctl;
use blastit_http::FLUSH_GRACE;
use blastit_sys::Signal;

use crate::child::Deadline;

use super::Supervisor;

/// How long the surviving children get after `SIGTERM` before `SIGKILL`, once
/// the drain is over.
pub const TERMINATE_GRACE: Duration = Duration::from_secs(2);

/// `d` in nanoseconds, in a `const` context: `Duration` comparisons are not
/// `const` on the MSRV (1.88).
const fn nanos(d: Duration) -> u128 {
    d.as_secs() as u128 * 1_000_000_000 + d.subsec_nanos() as u128
}

// `http` finishes its last responses within `FLUSH_GRACE` of `http.chan` closing,
// and init only kills it after `TERMINATE_GRACE`: the grace must fit inside that.
const _: () = assert!(nanos(FLUSH_GRACE) < nanos(TERMINATE_GRACE));

/// Where the shutdown is.
#[derive(Clone, Copy, Debug)]
pub(super) enum Shutdown {
    /// Still serving.
    Serving,
    /// `DRAIN` sent; waiting for the scheduler, or for the graceful timeout.
    Drain(Deadline),
    /// `SIGTERM` sent to everyone; waiting for them, or for the kick deadline.
    Terminate(Deadline),
}

impl<'a> Supervisor<'a> {
    /// `SIGTERM` or `SIGINT`: drain, then terminate (§8).
    pub(super) fn begin_shutdown(&mut self) {
        if self.shutting_down {
            return;
        }
        // A save still being probed is no longer wanted: the drain never starts.
        self.drop_probe();
        // A reload cycle in flight is abandoned, never finished: a shutdown must not
        // re-exec, and `exec_cycle` would hand over the scheduler's channel. `reloading`
        // is left as it is on purpose: when a cycle was in flight, a `SPAWN` arriving
        // now is held, not forked (`spawn` holds while it is set, and
        // `resume_held_spawns_when_idle` checks `shutting_down`).
        self.cycle = None;
        self.shutting_down = true;
        self.shutdown = Shutdown::Drain(Deadline::after(self.cfg.graceful_timeout));
        self.emitter.emit(&Event::now(
            Component::Init,
            EventKind::Shutdown(Lifecycle::default().with_stage("drain")),
        ));
        self.send_ctl(&Ctl::Drain);
    }

    /// Moves the shutdown along as the deadline passes or children leave.
    pub(super) fn progress_shutdown(&mut self) {
        match self.shutdown {
            Shutdown::Serving => {}
            Shutdown::Drain(deadline) => {
                let scheduler_gone = !self.components.values().any(|c| *c == Component::Scheduler);
                if scheduler_gone || deadline.expired() {
                    self.shutdown = Shutdown::Terminate(Deadline::after(TERMINATE_GRACE));
                    if scheduler_gone {
                        // Init lets go of the scheduler's end of `http.chan` first:
                        // while it is held, `http` never reads end-of-file, so it
                        // never finishes its last responses. Then `http` is left to
                        // exit by itself (`FLUSH_GRACE`), since a SIGTERM would drop
                        // those responses.
                        self.release_scheduler_chan();
                        self.signal_all_but_http(Signal::TERM);
                    } else {
                        // Graceful timeout with the scheduler still answering: http
                        // is told to stop now, as §8 says.
                        self.signal_all(Signal::TERM);
                    }
                }
            }
            Shutdown::Terminate(deadline) => {
                // A drained topology is owed no signal, but a child that exited
                // between two wakes is still an unreaped zombie here; the final
                // sweep below is what collects it before init exits.
                let drained = self.children.is_empty() && self.components.is_empty();
                if drained || deadline.expired() {
                    if !drained {
                        self.kill_all();
                    }
                    self.reap_every_child(TERMINATE_GRACE);
                    self.finish();
                }
            }
        }
    }

    /// Drops init's copy of the scheduler's end of `http.chan`, kept on a dev boot
    /// with reload for a cycle to adopt. Only the shutdown calls it, once the
    /// scheduler is gone, so nothing will ever adopt the channel again.
    fn release_scheduler_chan(&mut self) {
        if let Some(adoption) = self.adoption.as_mut() {
            adoption.chan = None;
        }
    }

    /// Emits the last event and exits `0` (§8).
    ///
    /// `blastit dev` does the two things a dev boot owes the operator before it
    /// goes: it writes the `--learn` proposals (`R29`) and removes the
    /// ephemeral runtime root (`R20`). The exit code is `dev`'s: `0` clean,
    /// `1` when `--learn` refused a statement or could not write the manifest.
    fn finish(&mut self) -> ! {
        // Nothing may outlive init: a load probe still running ends with its group (#516).
        self.drop_probe();
        self.emitter.emit(&Event::now(
            Component::Init,
            EventKind::Shutdown(Lifecycle::default().with_stage("stopped")),
        ));
        let code = match self.learn.take() {
            Some(learn) => learn.run.finish(
                &self.cfg.manifest,
                self.cfg.uid_base,
                self.cfg.log_format == crate::config::LogFormat::Pretty,
            ),
            None => 0,
        };
        if let Some(dev) = self.dev.take() {
            dev.cleanup();
        }
        crate::coverage::flush();
        // SAFETY: init is exiting; `_exit` runs no handler.
        unsafe { libc::_exit(code) }
    }
}
