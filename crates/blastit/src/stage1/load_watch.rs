//! The watchdog around the application's load: a clock limit and a way to stop.
//!
//! `load::embed` imports the app on init's main thread, and init has blocked
//! `SIGTERM`/`SIGINT`/`SIGHUP`/`SIGCHLD` behind a `signalfd` that nothing reads until
//! the supervisor runs. An import that never finishes therefore held the boot for
//! ever, and a `SIGTERM` sat unread until `SIGKILL`. This module reads that
//! `signalfd` and the clock from a second thread **while the import runs**:
//!
//! - the limit (`BLASTIT_PROBE_TIMEOUT_MS`, the one boot-probe limit) passing refuses
//!   the boot with one sentence and exit `1`, like any other load failure;
//! - `SIGTERM`/`SIGINT` stops the boot as a stop always does (exit `0`), killing the
//!   components this image forked first, so no port stays bound;
//! - any other signal the thread consumed is raised again once the load is over, so the
//!   supervisor's `signalfd` still sees it.
//!
//! The thread never touches the interpreter and is joined before the load's result is
//! used, so init is single-threaded again by the time it forks a view. It guards the
//! app's import only, never the visibility gates before it: those fork a probe child
//! to ask the kernel as another uid, and a fork refuses a process with a second thread
//! (it would fall back to the mode bits). Both exits are
//! `_exit`: the main thread may hold the GIL, and libc's handlers could deadlock on it.

use std::os::fd::OwnedFd;
use std::time::{Duration, Instant};

use blastit_events::{Component, Event, EventKind, Lifecycle};
use blastit_sys::{kill, pipe, reap, Pid, Signal, SignalFd};
use rustix::event::{poll, PollFd, PollFlags, Timespec};

use crate::dev_learn::Dev;
use crate::logs::Emitter;

/// How long killed components get to be reaped before init leaves anyway.
const REAP_BUDGET: Duration = Duration::from_secs(2);

/// What the watchdog needs to refuse or stop a boot, all borrowed from the boot.
pub(super) struct LoadWatch<'a> {
    /// Where the refusal and the shutdown events go.
    pub(super) emitter: &'a Emitter,
    /// The `blastit dev` runtime root to remove on the way out.
    pub(super) dev: Option<&'a Dev>,
    /// The `signalfd` init supervises on; the supervisor reads it after the load.
    pub(super) signals: &'a SignalFd,
    /// The `module:attribute` being imported, for the refusal sentence.
    pub(super) app: &'a str,
    /// How long the load may take: `BLASTIT_PROBE_TIMEOUT_MS`.
    pub(super) limit: Duration,
    /// The components this image forked and so owns. Empty for a reload's
    /// replacement image, whose components belong to the topology it replaces.
    pub(super) owned: Vec<Pid>,
}

impl LoadWatch<'_> {
    /// Runs `load` with the watchdog beside it.
    ///
    /// # Errors
    ///
    /// A sentence when the watchdog itself could not start; the load never ran.
    pub(super) fn guard<T>(&self, load: impl FnOnce() -> T) -> Result<T, String> {
        let (stop, release) =
            pipe().map_err(|err| format!("the load watchdog could not start: pipe: {err}"))?;
        let (value, consumed) = std::thread::scope(|scope| {
            let watcher = std::thread::Builder::new()
                .name("load-watch".to_string())
                .spawn_scoped(scope, || self.watch(&stop))
                .map_err(|err| format!("the load watchdog could not start: thread: {err}"))?;
            let value = load();
            // The write end closing is the watchdog's "the load is over".
            drop(release);
            Ok::<_, String>((value, watcher.join().unwrap_or_default()))
        })?;
        for signal in consumed {
            let _ = kill(Pid::current(), signal);
        }
        Ok(value)
    }

    /// The watchdog thread: waits for the end of the load, the limit or a stop signal.
    /// Returns the signals it consumed that were not a stop, in order.
    fn watch(&self, stop: &OwnedFd) -> Vec<Signal> {
        let deadline = Instant::now() + self.limit;
        let mut consumed = Vec::new();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let timeout = Timespec {
                tv_sec: left.as_secs().min(i64::MAX as u64) as _,
                tv_nsec: left.subsec_nanos() as _,
            };
            let mut fds = [
                PollFd::from_borrowed_fd(self.signals.as_fd(), PollFlags::IN),
                PollFd::new(stop, PollFlags::IN),
            ];
            match poll(&mut fds, Some(&timeout)) {
                Ok(_) => {}
                Err(rustix::io::Errno::INTR) => continue,
                Err(_) => return consumed,
            }
            // The load finished: a limit that struck in the same instant is moot.
            if !fds[1].revents().is_empty() {
                return consumed;
            }
            if !fds[0].revents().is_empty() {
                self.drain(&mut consumed);
            } else if Instant::now() >= deadline {
                self.refuse_slow();
            }
        }
    }

    /// Reads every pending signal: a stop ends the boot, anything else is kept.
    fn drain(&self, consumed: &mut Vec<Signal>) {
        while let Ok(Some(signal)) = self.signals.read() {
            if signal == Signal::TERM || signal == Signal::INT {
                self.stop();
            }
            consumed.push(signal);
        }
    }

    /// The limit passed: one sentence, exit `1`.
    fn refuse_slow(&self) -> ! {
        self.stop_components();
        super::fail(self.emitter, self.dev, &refusal(self.app, self.limit))
    }

    /// `SIGTERM`/`SIGINT` during the load: the same two events and exit `0` as a
    /// stop while serving, with nothing yet to drain.
    fn stop(&self) -> ! {
        for stage in ["drain", "stopped"] {
            self.emitter.emit(&Event::now(
                Component::Init,
                EventKind::Shutdown(Lifecycle::default().with_stage(stage)),
            ));
        }
        self.stop_components();
        if let Some(dev) = self.dev {
            dev.cleanup();
        }
        crate::coverage::flush();
        // SAFETY: init is exiting; the main thread may hold the GIL, so no handler runs.
        unsafe { libc::_exit(0) }
    }

    /// `SIGKILL` to every component this image forked, then reaps them, so the
    /// listener is closed and no zombie outlives init.
    fn stop_components(&self) {
        if self.owned.is_empty() {
            return;
        }
        for pid in &self.owned {
            let _ = kill(*pid, Signal::KILL);
        }
        let deadline = Instant::now() + REAP_BUDGET;
        while Instant::now() < deadline {
            match reap() {
                Ok(reaped) if !reaped.exhausted => std::thread::sleep(Duration::from_millis(2)),
                _ => break,
            }
        }
    }
}

/// The refusal sentence for an app still loading when `limit` passed.
fn refusal(app: &str, limit: Duration) -> String {
    format!(
        "{app} did not finish loading within {}; raise BLASTIT_PROBE_TIMEOUT_MS if it is slow \
         on purpose",
        phrase(limit)
    )
}

/// `120 s` for a whole number of seconds, `1500 ms` otherwise.
fn phrase(limit: Duration) -> String {
    if limit.subsec_nanos() == 0 {
        format!("{} s", limit.as_secs())
    } else {
        format!("{} ms", limit.as_millis())
    }
}
