//! The supervisor's accept and dispatch loop: one `poll(2)` over every source,
//! then the signal, `ctl.chan`, log-pipe and reload wakeups it found ready (§4.5).

use std::os::fd::{AsRawFd, BorrowedFd};
use std::time::{Duration, Instant};

use blastit_events::{Component, Event, EventKind, ManifestWarning};
use blastit_frame::{Ctl, Frame};
use blastit_sys::{Signal, recv_with_fd};

use super::ctl::ctl_read_lost_peer;
use super::shutdown::Shutdown;
use super::{Source, Supervisor, reload_stopped, reload_unavailable};
use crate::dev_reload::{Effect, Reload};
use crate::logs::{Emitter, Pipe, lossy};

impl<'a> Supervisor<'a> {
    /// Runs until the process is asked to stop, then exits (§8).
    pub fn run(&mut self) -> ! {
        // #679: an app that could not start on its first boot is refused exactly as a broken save
        // is (#675): the one warning, and the scheduler answers the error page until a save loads.
        // `ready` was already emitted, because the server is up.
        if let Some(sentence) = self.start_error.take().filter(|_| self.dev.is_some()) {
            self.refuse_save(&sentence);
        }
        loop {
            self.poll_once();
            self.reap_children();
            self.progress_probe();
            self.progress_cycle();
            self.resume_held_spawns_when_idle();
            self.progress_shutdown();
        }
    }

    /// One `poll` and everything it found ready.
    fn poll_once(&mut self) {
        // The shutdown deadline and the debounce window share the timeout: the
        // loop must wake for whichever comes first, and it sleeps forever while
        // neither is armed (§4.5).
        let mut timeout = match self.shutdown {
            Shutdown::Serving => None,
            Shutdown::Drain(deadline) | Shutdown::Terminate(deadline) => Some(deadline.left()),
        };
        if let Some(deadline) = self.reload.as_ref().and_then(Reload::next_deadline) {
            let left = deadline.saturating_duration_since(Instant::now());
            timeout = Some(timeout.map_or(left, |current| current.min(left)));
        }
        // A cycle between wakeups needs a bounded timeout of its own: the
        // scheduler retires views and exits without a reload descriptor or a
        // shutdown deadline ever being armed. A cycle that is checking the app has
        // the probe's tick instead, and its deadline is not the probe's clock (#537).
        if let Some(cycle) = self.cycle.as_ref().filter(|cycle| !cycle.checking()) {
            let left = cycle.deadline.left();
            timeout = Some(timeout.map_or(left, |current| current.min(left)));
        }
        // A load probe has no descriptor in the poll set: it is looked at on a short
        // tick until it ends (its `SIGCHLD` wakes the loop too).
        if self.probe.is_some() {
            let tick = Duration::from_millis(25);
            timeout = Some(timeout.map_or(tick, |current| current.min(tick)));
        }
        // The reload's descriptors are appended last: the watcher's poll
        // duplicate first, then every live report end (§4.5).
        let mut reload_fds: Vec<std::os::fd::RawFd> = Vec::new();
        let (ready, polled_sources): (Vec<rustix::event::PollFlags>, usize) = {
            let mut pollfds: Vec<rustix::event::PollFd<'_>> =
                Vec::with_capacity(self.sources.len() + 2);
            pollfds.push(rustix::event::PollFd::from_borrowed_fd(
                self.signals.as_fd(),
                rustix::event::PollFlags::IN,
            ));
            if let Some(ctl) = self.ctl.as_ref() {
                pollfds.push(rustix::event::PollFd::new(
                    ctl,
                    rustix::event::PollFlags::IN,
                ));
            }
            if let Some(learn) = self.learn.as_ref().filter(|learn| learn.open) {
                pollfds.push(rustix::event::PollFd::new(
                    &learn.obs,
                    rustix::event::PollFlags::IN,
                ));
            }
            for source in &self.sources {
                pollfds.push(rustix::event::PollFd::new(
                    &source.fd,
                    rustix::event::PollFlags::IN,
                ));
            }
            if let Some(reload) = self.reload.as_mut() {
                reload.poll_fds(&mut reload_fds);
            }
            for fd in &reload_fds {
                // SAFETY: every number came from `Reload::poll_fds`, whose
                // descriptors the `Reload` owns; nothing drops it before `poll`
                // returns below, and the loop is single-threaded.
                let borrowed = unsafe { BorrowedFd::borrow_raw(*fd) };
                pollfds.push(rustix::event::PollFd::from_borrowed_fd(
                    borrowed,
                    rustix::event::PollFlags::IN,
                ));
            }
            let timespec = timeout.map(|left| rustix::event::Timespec {
                tv_sec: left.as_secs().min(i64::MAX as u64) as _,
                tv_nsec: left.subsec_nanos() as _,
            });
            // The number of log sources **in the poll set**, read here while it
            // is being built: `read_ctl` below can fork a view and push two
            // more, and the reload's descriptors sit after the ones that were
            // polled, not after the ones init now owns.
            let polled_sources = self.sources.len();
            let flags: Vec<rustix::event::PollFlags> =
                match rustix::event::poll(&mut pollfds, timespec.as_ref()) {
                    Ok(_) => pollfds.iter().map(|fd| fd.revents()).collect(),
                    Err(err) => self.fail(&format!("poll: {err}")),
                };
            // `ctl.chan` leaves the poll set once the scheduler's end is gone,
            // and the sources then start an entry earlier.
            let learn_polled = self.learn.as_ref().is_some_and(|learn| learn.open);
            self.source_base = usize::from(self.ctl.is_some()) + usize::from(learn_polled) + 1;
            (flags, polled_sources)
        };

        if ready
            .first()
            .is_some_and(|flags| flags.intersects(readable()))
        {
            self.drain_signals();
        }
        if self.ctl.is_some()
            && ready
                .get(1)
                .is_some_and(|flags| flags.intersects(readable()))
        {
            self.read_ctl();
        }
        let learn_at = if self.ctl.is_some() { 2 } else { 1 };
        if self.learn.as_ref().is_some_and(|learn| learn.open)
            && ready
                .get(learn_at)
                .is_some_and(|flags| flags.intersects(readable()))
            && let Some(learn) = self.learn.as_mut()
        {
            learn.poll();
        }

        let emitter = self.emitter;
        let base = self.source_base;
        let mut closed: Vec<usize> = Vec::new();
        let polled = polled_source_range(polled_sources, self.sources.len());
        for index in polled {
            let Some(flags) = ready.get(index + base) else {
                continue;
            };
            if !flags.intersects(readable()) {
                continue;
            }
            let source = &mut self.sources[index];
            if matches!(
                read_source(source, emitter, self.learn.as_mut()),
                SourceRead::Closed
            ) {
                closed.push(index);
            }
        }
        for index in closed.into_iter().rev() {
            let mut source = self.sources.remove(index);
            let mut lines: Vec<Vec<u8>> = Vec::new();
            source.lines.flush(&mut lines);
            for line in lines {
                emit_line(emitter, &source.pipe, &line);
            }
        }

        // The reload's own wakeups: a ready watcher or report end, and then the
        // armed deadline. `tick` is a no-op while the window is not due, so the
        // deadline needs no separate "did poll time out" question.
        if !reload_fds.is_empty() {
            let first = reload_base(base, polled_sources);
            let mut effects: Vec<Effect> = Vec::new();
            if let Some(reload) = self.reload.as_mut() {
                let now = reload.now();
                for (offset, fd) in reload_fds.iter().enumerate() {
                    if let Some(flags) = ready.get(first + offset)
                        && flags.intersects(readable())
                    {
                        // The flags travel with the descriptor: a hangup is the
                        // one thing a report end's `read` cannot report.
                        effects.extend(reload.on_fd(*fd, *flags, now));
                    }
                }
                effects.extend(reload.tick(now));
            }
            self.apply_effects(effects);
        }
    }

    /// Turns one policy step into what init does: one event, one `Ctl::Reload`,
    /// and — when the watcher is gone — one warning and no retry (§4.6, §4.7).
    fn apply_effects(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                // A reload or a hot notice that lands while a cycle drains is not
                // applied now: the replacement's reconcile sees the save as a
                // change (§4.6 step 7), and an abandoned drain replays it once
                // (§4.6 step 4, `retry.rs`). A refusal or a dead watcher is still
                // reported.
                effect @ (Effect::Reload(_) | Effect::Hot { .. }) if self.cycle.is_some() => {
                    self.defer(effect);
                }
                // The all-views transaction, or the cycle when the changed file
                // is one every view's heap already holds (§4.5, §4.6). The cycle
                // runs in every build that can re-exec (`reload_source`).
                Effect::Reload(fire)
                    if (fire.needs_cycle() || self.needs_fresh_image())
                        && self.reload_source.is_some() =>
                {
                    self.begin_cycle(&fire.files, fire.reason);
                }
                Effect::Reload(fire) => self.reload_all(&fire),
                // Only Vite module-graph files of Node views changed: the views
                // that hold them refresh in place (`ADR-0018` point 6).
                Effect::Hot { files, sources } => self.reload_hot(&files, &sources),
                // The ladder's one `dev.reload.unavailable`: marking ran out of
                // room (`ENOSPC`, or the `MAX_MARKS` cap). The marks already
                // placed keep watching, so the watcher is **kept** — this is
                // not the dead arm (§4.7, `T32`).
                Effect::Unavailable(why) => reload_unavailable(self.emitter, &why),
                // A running watcher that dies produces one `manifest.warning`
                // and no second watcher: closing the group and its duplicate is
                // dropping the one watcher (§4.7).
                Effect::Stopped(why) => {
                    reload_stopped(self.emitter, &why);
                    self.reload = None;
                }
            }
        }
    }

    /// Reads every pending signal from the `signalfd`.
    fn drain_signals(&mut self) {
        loop {
            match self.signals.read() {
                Ok(Some(Signal::CHILD)) => {}
                Ok(Some(Signal::TERM | Signal::INT)) => self.begin_shutdown(),
                Ok(Some(_)) => {}
                Ok(None) => return,
                Err(err) => self.fail(&format!("signalfd: {err}")),
            }
        }
    }

    /// Reads `ctl.chan` once and handles every complete frame it holds.
    fn read_ctl(&mut self) {
        let Some(raw) = self.ctl.as_ref().map(AsRawFd::as_raw_fd) else {
            return;
        };
        let mut buffer = [0u8; 4096];
        // SAFETY: `raw` is the descriptor of `self.ctl`, which is still open
        // here; the borrow is deliberately short so the end-of-file path below
        // can drop the channel.
        let ctl = unsafe { BorrowedFd::borrow_raw(raw) };
        let (read, fd) = match recv_with_fd(ctl, &mut buffer) {
            Ok(read) => read,
            // The socket is non-blocking and `poll` said there was something to
            // read; `EAGAIN` here is a race that costs nothing, because the poll
            // set is level-triggered.
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => return,
            // A scheduler that closes its end while messages are still queued
            // for it reads back as a reset, not as end-of-file. To init that is
            // the same event, and `ctl_closed` decides what a gone scheduler
            // costs: fatal while serving, the normal end of a drain.
            Err(err) if ctl_read_lost_peer(&err) => {
                self.ctl_closed();
                return;
            }
            Err(err) => self.fail(&format!("ctl.chan: {err}")),
        };
        // init never receives a descriptor on ctl.chan; if one arrives it is
        // closed rather than leaked.
        drop(fd);
        if read == 0 {
            self.ctl_closed();
            return;
        }
        self.decoder.push(&buffer[..read]);
        loop {
            match self.decoder.next_frame() {
                Ok(Some((_id, frame))) => self.on_ctl(frame),
                Ok(None) => break,
                Err(err) => self.fail(&format!("ctl.chan: {err}")),
            }
        }
    }

    /// The scheduler's end of `ctl.chan` is gone: end-of-file, or the reset a
    /// scheduler that closed with messages still queued for it leaves behind.
    ///
    /// While shutting down that is the normal end of the drain: the scheduler
    /// left, so init stops polling a dead channel and moves on to terminating
    /// everyone else. In a reload cycle's `Stopping` stage it is the scheduler
    /// being stopped on purpose (§4.6 step 5), so it is not a death either. At any
    /// other time it means the scheduler died without being reaped, which is
    /// fatal (§8).
    fn ctl_closed(&mut self) {
        self.ctl = None;
        if self.shutting_down {
            let scheduler = self
                .components
                .iter()
                .find(|(_, component)| **component == Component::Scheduler)
                .map(|(pid, _)| *pid);
            if let Some(pid) = scheduler {
                self.components.remove(&pid);
            }
            return;
        }
        // A cycle stopped the scheduler on purpose: its exit is expected, and
        // the pid is kept until it is reaped so `progress_cycle` never execs
        // over a live scheduler that still owns `http.chan`.
        if self.scheduler_stopping() {
            return;
        }
        self.fail("ctl.chan: the scheduler closed the channel");
    }

    /// Handles one `ctl.chan` message from the scheduler.
    fn on_ctl(&mut self, frame: Frame) {
        let message = match frame {
            Frame::Ctl(message) => message,
            other => self.fail(&format!(
                "ctl.chan: unexpected {other:?} from the scheduler"
            )),
        };
        match message {
            Ctl::Spawn { route } => self.spawn(route),
            Ctl::Retire { route, pid, reason } => self.retire(route, pid, &reason),
            // init is the sender of SPAWNED, EXITED, DRAIN, RELOAD, RELOAD_DRAIN, DEV_ERROR and
            // DEV_OK; a scheduler that sends one back has broken the protocol, but that is not
            // worth killing a process over.
            Ctl::Drain
            | Ctl::ReloadDrain
            | Ctl::Reload
            | Ctl::Exited { .. }
            | Ctl::Spawned { .. }
            | Ctl::DevError { .. }
            | Ctl::DevOk => self.emitter.emit(&Event::now(
                Component::Init,
                EventKind::ManifestWarning(ManifestWarning::new(
                    "the scheduler sent a ctl.chan message init sends; ignored",
                )),
            )),
        }
    }
}

/// What reading one source found.
enum SourceRead {
    /// Still open.
    Open,
    /// Reached end-of-file.
    Closed,
}

/// Reads a ready pipe once, turning complete lines into events.
///
/// One `read` per `poll` wakeup: the pipes are blocking, and a second read
/// would wait for a writer that may never come.
fn read_source(
    source: &mut Source,
    emitter: &Emitter,
    learn: Option<&mut crate::dev_learn::Learn>,
) -> SourceRead {
    let mut buffer = [0u8; 16 * 1024];
    let read = loop {
        match rustix::io::read(&source.fd, &mut buffer) {
            Ok(read) => break read,
            Err(rustix::io::Errno::INTR) => continue,
            Err(_) => break 0,
        }
    };
    if read == 0 {
        return SourceRead::Closed;
    }
    let mut lines: Vec<Vec<u8>> = Vec::new();
    source.lines.push(&buffer[..read], &mut lines);
    let mut learn = learn;
    for line in &lines {
        // `dev --learn` needs the requests the scheduler could not route: they
        // are the ones a `[[route]]` is proposed for (`R28`).
        if let Some(learn) = learn.as_deref_mut()
            && source.pipe.is_events()
            && source.pipe.component() == Component::Scheduler
        {
            learn.run.note_event(&lossy(line));
        }
        emit_line(emitter, &source.pipe, line);
    }
    SourceRead::Open
}

/// Logs one line of a pipe's output.
fn emit_line(emitter: &Emitter, pipe: &Pipe, line: &[u8]) {
    let line = lossy(line);
    match pipe.is_events() {
        true => emitter.forward(pipe, &line),
        false => emitter.emit_output(pipe, &line),
    }
}

/// The `poll` flags that mean "there is something to read".
fn readable() -> rustix::event::PollFlags {
    rustix::event::PollFlags::IN | rustix::event::PollFlags::HUP | rustix::event::PollFlags::ERR
}

/// The log-source indices one wakeup may read.
///
/// Only the sources that were **in the poll set** have a ready slot: `ready`
/// carries `polled_sources` of them and the reload's descriptors come after. A
/// `Ctl::Spawn` handled by `read_ctl` in the same wakeup forks a view, which
/// pushes two log pipes onto `self.sources` — but `ready` has no slot for them.
/// Reading them indexes a reload descriptor's flag as if it were a source's and
/// then `read_source`s an empty pipe, and the pipes are blocking: one
/// misalignment parks init in `read(2)` for good instead of costing a wakeup.
/// The live count is still applied, because a source that went away must never
/// be indexed either.
fn polled_source_range(polled_sources: usize, live_sources: usize) -> std::ops::Range<usize> {
    0..polled_sources.min(live_sources)
}

/// The `ready` index where this wakeup's reload descriptors start.
///
/// The reload's descriptors are appended to the poll set after every log source,
/// so their base is the number of sources that were **polled** — never the
/// number init owns after `read_ctl` forked (the same shift, in the other
/// direction).
fn reload_base(base: usize, polled_sources: usize) -> usize {
    base + polled_sources
}
