//! Process bookkeeping: which pid is which view child, and what a reaped child
//! means (§4, §8). The one authority for a route's pids is [`ChildTable`].

use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use blastit_events::{
    Component, Event, EventKind, ExitKind, Level, Lifecycle, ManifestWarning, ProcessExited,
    RetireReason,
};
use blastit_frame::Ctl;
use blastit_sys::{ExitStatus, Pid, Signal, kill, reap_with_probe};

use crate::child::Deadline;
use crate::dev_reload::EndId;

use super::Supervisor;

/// A live view process.
#[derive(Debug)]
pub(super) struct ViewChild {
    pub(super) route: usize,
    pub(super) uid: u32,
    /// The report end this pid owns, when it has one (`dev` with reload on, and
    /// a slot that reports).
    ///
    /// `spawn_now` registers it and reaping revokes exactly this end. A route's
    /// other workers hold their own ends, so reaping one never touches them
    /// (§4.4).
    pub(super) end: Option<EndId>,
}

/// How many reaped view pids init remembers. A `RETIRE` for one of them is a
/// silent no-op: the view left on its own a moment before the scheduler asked
/// (#649). Bounded, so no pid is remembered for ever.
const RECENT_EXITS: usize = 32;

/// Every supervised view child, by pid.
///
/// Its `route` is the one init forked it for, and the only route it may be
/// retired or reported as (`ADR-0015` decision 6). The pid is the key because a
/// route owns a pool now: the pid is what the kernel, the scheduler and the
/// events all name, and it is the one fact that tells a route's workers apart.
#[derive(Debug, Default)]
pub(super) struct ChildTable {
    by_pid: HashMap<i32, ViewChild>,
    /// The retirements init honoured, by pid, until each pid is reaped (#649).
    retired: HashMap<i32, RetireReason>,
    /// The `(route, pid)` of the last [`RECENT_EXITS`] reaped children, oldest first.
    recent: VecDeque<(usize, i32)>,
}

impl ChildTable {
    /// Records a child init just forked.
    pub(super) fn insert(&mut self, pid: i32, child: ViewChild) {
        self.recent.retain(|(_, reaped)| *reaped != pid);
        self.by_pid.insert(pid, child);
    }

    /// Forgets a child that was reaped: its record, and the retirement init honoured
    /// for it, if any. The pid is remembered as recently reaped.
    fn remove(&mut self, pid: i32) -> Option<(ViewChild, Option<RetireReason>)> {
        let child = self.by_pid.remove(&pid)?;
        if self.recent.len() >= RECENT_EXITS {
            self.recent.pop_front();
        }
        self.recent.push_back((child.route, pid));
        Some((child, self.retired.remove(&pid)))
    }

    /// Records that init honoured a `RETIRE` for `pid`, and why.
    fn honour_retire(&mut self, pid: i32, reason: RetireReason) {
        self.retired.insert(pid, reason);
    }

    /// Whether `pid` was a child of `route` that init reaped a moment ago (#649).
    fn reaped_recently(&self, route: usize, pid: i32) -> bool {
        self.recent.contains(&(route, pid))
    }

    /// The route init forked `pid` for, if it is still a live child.
    pub(super) fn route_of(&self, pid: i32) -> Option<usize> {
        self.by_pid.get(&pid).map(|child| child.route)
    }

    /// How many children `route` owns right now.
    pub(super) fn count_for(&self, route: usize) -> u32 {
        u32::try_from(
            self.by_pid
                .values()
                .filter(|child| child.route == route)
                .count(),
        )
        .unwrap_or(u32::MAX)
    }

    /// The `(route, pid)` check `RETIRE` makes: only a pid this boot forked for
    /// *that* route may be signalled.
    fn may_retire(&self, route: usize, pid: i32) -> bool {
        self.route_of(pid) == Some(route)
    }

    /// Every live child's pid.
    pub(super) fn pids(&self) -> impl Iterator<Item = i32> + '_ {
        self.by_pid.keys().copied()
    }

    /// Whether init currently supervises no view at all.
    pub(super) fn is_empty(&self) -> bool {
        self.by_pid.is_empty()
    }
}

impl<'a> Supervisor<'a> {
    /// `RETIRE`: kill the view the scheduler no longer wants (§2.4).
    ///
    /// Views are retired when the scheduler finds them idle, over their request
    /// cap or damaged. Only a pid init itself forked for *that* route is killed:
    /// a RETIRE naming anything else is a protocol error the supervisor
    /// ignores, because init is the one process that must not be talked into
    /// signalling an arbitrary pid. A pid init reaped a moment ago is not an error:
    /// its exit won the race with this retirement (#649). The honoured reason is
    /// kept, so the view's exit is reported as the planned one it is.
    pub(super) fn retire(&mut self, route: u32, pid: u32, reason: &str) {
        let raw = pid as i32;
        let index = route as usize;
        if !self.children.may_retire(index, raw) {
            if !self.children.reaped_recently(index, raw) {
                self.emitter.emit(&Event::now(
                    Component::Init,
                    EventKind::ManifestWarning(ManifestWarning::new(format!(
                        "RETIRE for pid {pid}, which is not a live view of route {route}; ignored"
                    ))),
                ));
            }
            return;
        }
        let Some(pid) = Pid::from_raw(raw) else {
            return;
        };
        self.children
            .honour_retire(raw, RetireReason::parse(reason));
        if let Err(err) = kill(pid, Signal::KILL) {
            // A view that is already gone is fine: its exit is reported when it
            // is reaped.
            self.emitter.emit(&Event::now(
                Component::Init,
                EventKind::ManifestWarning(ManifestWarning::new(format!(
                    "killing view {pid}: {err}"
                ))),
            ));
        }
    }

    /// Reaps every child that has exited, and reports each one (§4, §8).
    ///
    /// Returns `true` when the sweep reached `ECHILD` — no child is left — which
    /// is what tells the shutdown drain ([`Supervisor::reap_every_child`]) that
    /// there is nothing more to wait for.
    pub(super) fn reap_children(&mut self) -> bool {
        // The sweep ends the load probe's group itself when it finds the probe exited
        // (`reap_with_probe`, #516): the probe is never collected without it.
        let probe = self
            .probe
            .as_ref()
            .filter(|probe| probe.exited.is_none())
            .map(|probe| probe.pid);
        match reap_with_probe(probe) {
            Ok(reaped) => {
                self.handle_reaped(reaped.ended);
                reaped.exhausted
            }
            Err(err) => self.fail(&format!("reaping: {err}")),
        }
    }

    /// Reports the children one `waitpid` sweep collected.
    ///
    /// Split out of [`Supervisor::reap_children`] so the last drain of a
    /// shutdown ([`Supervisor::reap_every_child`]) reports an exit it reaped
    /// itself exactly the way the `SIGCHLD` wakeup would.
    fn handle_reaped(&mut self, reaped: Vec<(Pid, ExitStatus)>) {
        for (pid, status) in reaped {
            let raw = pid.as_raw();
            // The load probe is no view and no component: its status is the answer
            // its save waits for (#513), kept until `progress_probe` reads it. The sweep
            // ended its group before reporting it (#516).
            if let Some(probe) = self
                .probe
                .as_mut()
                .filter(|probe| probe.pid.as_raw() == raw)
            {
                probe.exited = Some(status);
                continue;
            }
            if let Some(component) = self.components.get(&raw).copied() {
                self.components.remove(&raw);
                self.component_exit(component, pid, status);
                continue;
            }
            let Some((view, retirement)) = self.children.remove(raw) else {
                // An orphan PID 1 inherited: blastit did not fork it, so there
                // is nothing to report.
                continue;
            };
            // The view's report end goes with the process: a closed end is
            // revoked in the same wakeup that reaped it, so the poll set never
            // spins on a dead peer (§4.4). Only this pid's own end goes; the
            // route's other workers keep theirs.
            self.revoke_report(view.end);
            self.view_exit(view, pid, status, retirement);
        }
    }

    /// Closes one view's report end, if it has one, and its set with it (§4.4).
    pub(super) fn revoke_report(&mut self, end: Option<EndId>) {
        if let (Some(end), Some(reload)) = (end, self.reload.as_mut()) {
            reload.policy().reports().revoke(end);
        }
    }

    /// Reports a view's exit to the scheduler and to the log (§4). A view init
    /// retired is the planned exit it is: `info`, with the retire reason (#649).
    fn view_exit(
        &mut self,
        view: ViewChild,
        pid: Pid,
        status: ExitStatus,
        retirement: Option<RetireReason>,
    ) {
        let record = match retirement {
            Some(reason) => {
                ProcessExited::retired(pid.as_raw() as u32, view.uid, planned_exit(status), reason)
            }
            None => ProcessExited::new(pid.as_raw() as u32, view.uid, exit_kind(status)),
        };
        let event = Event::now(Component::Init, EventKind::ProcessExited(record));
        let event = match self.routes.get(view.route) {
            Some(route) => event.with_route(route.name.clone()),
            None => event,
        };
        self.emitter.emit(&event);

        self.send_ctl(&Ctl::Exited {
            route: view.route as u32,
            pid: pid.as_raw() as u32,
            status: frame_status(status),
        });
    }

    /// A component of blastit exited: fatal unless init is shutting down (§8).
    ///
    /// The one exception is the scheduler a reload **cycle** stopped on purpose
    /// (§4.6 step 5): in the cycle's `Stopping` stage its exit is the expected
    /// stop, logged at `info` with no `shutdown` event, and the cycle then re-execs
    /// this image. In any earlier stage it is a death: a topology whose scheduler is
    /// gone must not keep claiming to serve. The cycle is cleared in the same wakeup
    /// that execs, and a replacement image starts with none, so a **later** scheduler
    /// death — including one in the new image — is fatal again.
    fn component_exit(&mut self, component: Component, pid: Pid, status: ExitStatus) {
        let expected = component == Component::Scheduler && self.scheduler_stopping();
        let event = Event::now(
            Component::Init,
            EventKind::ProcessExited(ProcessExited::new(
                pid.as_raw() as u32,
                0,
                exit_kind(status),
            )),
        );
        let event = event.with_level(if self.shutting_down || expected {
            Level::Info
        } else {
            Level::Error
        });
        self.emitter.emit(&event);

        if self.shutting_down || expected {
            return;
        }
        self.kill_all();
        self.emitter.emit(&Event::now(
            Component::Init,
            EventKind::Shutdown(Lifecycle::default().with_stage(format!("{component}-died"))),
        ));
        if let Some(dev) = self.dev.take() {
            dev.cleanup();
        }
        crate::coverage::flush();
        // SAFETY: init is exiting; `_exit` runs no handler and cannot deadlock
        // with the GIL held.
        unsafe { libc::_exit(1) }
    }

    /// `signal` to every live child.
    pub(super) fn signal_all(&self, signal: Signal) {
        self.signal_children(signal);
        self.signal_probe(signal);
    }

    /// `signal` to every live child and component of init, not the load probe.
    fn signal_children(&self, signal: Signal) {
        self.signal_pids(signal, self.components.keys().copied());
    }

    /// `signal` to every child, every component but `http`, and the load probe.
    ///
    /// Used once the scheduler is gone: `http` then finishes the responses the
    /// scheduler handed over, and exits by itself when `http.chan` closes.
    pub(super) fn signal_all_but_http(&self, signal: Signal) {
        let others = self
            .components
            .iter()
            .filter(|(_, component)| **component != Component::Http)
            .map(|(raw, _)| *raw);
        self.signal_pids(signal, others);
        self.signal_probe(signal);
    }

    /// `signal` to every view and to the given component pids.
    fn signal_pids(&self, signal: Signal, components: impl Iterator<Item = i32>) {
        for raw in self.children.pids().chain(components) {
            if let Some(pid) = Pid::from_raw(raw) {
                let _ = kill(pid, signal);
            }
        }
    }

    /// `SIGKILL` to every live child, and the load probe's group with them: a probe still
    /// running is ended first, so no path that kills everything leaves its group alive
    /// (#516). Every caller is leaving init or has dropped the probe already.
    pub(super) fn kill_all(&mut self) {
        self.end_live_probe();
        self.signal_children(Signal::KILL);
    }

    /// Reaps for at most `budget`, so a killed child is gone before init exits.
    ///
    /// One [`blastit_sys::reap`] sweep per pass until it reports `ECHILD`, not
    /// until the bookkeeping looks empty: a scheduler that closes `ctl.chan` on
    /// its way out drops off `components` before its exit is reaped
    /// ([`Supervisor::ctl_closed`]), so an init that trusted the tables would
    /// `_exit` over a zombie. A container's PID 1 is often a shell or a test
    /// binary that never reaps, and a zombie keeps its `/proc` entry and start
    /// time — that is a "survivor" no liveness check can tell from a live one
    /// (§8). The budget bounds the wait for a child that ignores every signal;
    /// one that still runs past it is init's last resort.
    pub(super) fn reap_every_child(&mut self, budget: Duration) {
        let deadline = Deadline::after(budget);
        loop {
            if self.reap_children() || deadline.expired() {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

/// A wait status as the `process.exited` event wants it (§8.1).
pub fn exit_kind(status: ExitStatus) -> ExitKind {
    match status {
        ExitStatus::Code(code) => ExitKind::Status(code),
        ExitStatus::Signal(signal) => ExitKind::Signal(signal),
    }
}

/// How a view init retired ended, for its `process.exited` (#649). The `SIGKILL`
/// init sent it is no ending of the view's own, so it is `None`; a status or any
/// other signal is what the process did itself.
fn planned_exit(status: ExitStatus) -> Option<ExitKind> {
    match status {
        ExitStatus::Signal(signal) if signal == libc::SIGKILL => None,
        other => Some(exit_kind(other)),
    }
}

/// A wait status as the `EXITED` message wants it (§3).
pub fn frame_status(status: ExitStatus) -> blastit_frame::ExitStatus {
    match status {
        ExitStatus::Code(code) => blastit_frame::ExitStatus::Code(code),
        ExitStatus::Signal(signal) => blastit_frame::ExitStatus::Signal(signal),
    }
}
