//! The shutdown drain: `SIGTERM`/`SIGINT` → `DRAIN`, then `SIGTERM`, then
//! `SIGKILL`, then exit `0` (§8).

use std::time::Duration;

use blastit_events::{Component, Event, EventKind, Lifecycle};
use blastit_frame::Ctl;
use blastit_sys::Signal;

use crate::child::Deadline;

use super::Supervisor;

/// How long the surviving children get after `SIGTERM` before `SIGKILL`, once
/// the drain is over.
pub const TERMINATE_GRACE: Duration = Duration::from_secs(2);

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
        // No save's check is wanted once the shutdown runs, and a probe still running is
        // not a child that `kill_all` would see. Ending it here, through `end_probe`, takes
        // its group with it on every branch below (#516). A probe that has ended is a no-op.
        if self.shutting_down {
            self.drop_probe();
        }
        match self.shutdown {
            Shutdown::Serving => {}
            Shutdown::Drain(deadline) => {
                let scheduler_gone = !self.components.values().any(|c| *c == Component::Scheduler);
                if scheduler_gone || deadline.expired() {
                    self.shutdown = Shutdown::Terminate(Deadline::after(TERMINATE_GRACE));
                    self.signal_all(Signal::TERM);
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
