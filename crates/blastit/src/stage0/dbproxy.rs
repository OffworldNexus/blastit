use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::net::UnixListener;
use std::time::Duration;

use blastit_dbproxy::{DbproxyConfig, ListenerSpec, ProxySpec, write_config};
use blastit_events::{Component, Level, Stream};
use blastit_manifest::UidLayout;
use blastit_sys::{
    Fork, Pid, Rlimits, Signal, current_signal_mask, exec, harden_child,
    restore_signal_mask_in_child, set_dumpable,
};

use crate::child::{ChildIo, Deadline, read_one, wait_readable};
use crate::config::Config;
use crate::host::{Placement, Reexec};
use crate::logs::{Emitter, Waiting, fail, output_event};

use super::exec::{cstring, fork_ok, pipe_ok, program, reexec_argv};
use super::{CHILD_OUTPUT_TIMEOUT, DBPROXY_READY_TIMEOUT};

/// How long dbproxy has to report ready before the wait is worth a line (§1.2).
///
/// The ordinary ready byte lands in a few milliseconds. A boot still waiting
/// after this is the slow one the phase line exists for, so the line is printed
/// then — and never on the fast path, where it reads as a stall above a banner
/// that is already there.
const SLOW_READY_LINE: Duration = Duration::from_millis(200);

/// The limits dbproxy runs under: a descriptor budget sized from the
/// configuration, and no core file (§7.2).
///
/// `RLIMIT_NPROC` belongs to the view uids, so it is left alone here.
pub(super) fn dbproxy_limits(config: &Config) -> Rlimits {
    Rlimits {
        nproc: None,
        nofile: Some(config.component_nofile()),
        core_zero: true,
    }
}

/// Forks dbproxy, hands it the secrets and waits for its ready byte (§4).
///
/// Returns the pipes stage 1 needs to collect dbproxy's logs, or `None` when
/// there was no listener to serve.
pub(super) fn fork_dbproxy(
    emitter: &Emitter,
    config: &Config,
    placement: &Placement,
    prepared: &blastit_env::Prepared,
    listeners: Vec<(UnixListener, ListenerSpec)>,
) -> Option<DbproxyHandover> {
    if listeners.is_empty() {
        return None;
    }

    // §7.2: dbproxy is `execve`'d as `BLASTIT_UID_BASE + 3`, so the child has
    // to be able to *reach* the file before it is forked. A wheel installed
    // under a directory the dropped-to uids cannot pass — a checkout inside a
    // `0750` home, say — otherwise fails the boot with `exec dbproxy: Permission
    // denied (os error 13)`, which names neither the directory nor the fix.
    let layout = UidLayout::new(config.uid_base);
    // The route count is not needed here: the execute question never reads the
    // sticky exemption, which is the only thing the uid list is for.
    match crate::visibility::unexecutable(
        std::slice::from_ref(&placement.dbproxy),
        layout.dbproxy(),
        None,
        &crate::visibility::DroppedTo::of(layout, 0),
    ) {
        Ok(Some(blocker)) => fail(emitter, &blocker.message()),
        Ok(None) => {}
        Err(timed_out) => fail(emitter, &timed_out.message()),
    }

    let proxies: Vec<ProxySpec> =
        crate::dbproxy_wiring::proxy_specs(prepared, |name| config.max_connections_for(name));
    let document = DbproxyConfig::enforcing(
        proxies,
        listeners.iter().map(|(_, spec)| spec.clone()).collect(),
    );

    let (secrets_read, secrets_write) = pipe_ok(emitter, "secrets.pipe");
    let (events_read, events_write) = pipe_ok(emitter, "dbproxy events pipe");
    let (stdout_read, stdout_write) = pipe_ok(emitter, "dbproxy stdout pipe");
    let (stderr_read, stderr_write) = pipe_ok(emitter, "dbproxy stderr pipe");
    let (ready_read, ready_write) = pipe_ok(emitter, "dbproxy ready pipe");

    let mut keep = vec![
        secrets_read.as_raw_fd(),
        events_write.as_raw_fd(),
        ready_write.as_raw_fd(),
    ];
    keep.extend(listeners.iter().map(|(listener, _)| listener.as_raw_fd()));

    let child = ChildIo {
        stdout: Some(stdout_write),
        stderr: Some(stderr_write),
        keep,
        limits: dbproxy_limits(config),
        working_dir: None,
    };
    let uid = UidLayout::new(config.uid_base).dbproxy();

    match fork_ok(emitter) {
        Fork::Parent(pid) => {
            // The parent keeps only the read ends, and neither end of the pg
            // listeners: dbproxy owns those after the fork.
            drop(secrets_read);
            drop(events_write);
            drop(ready_write);
            drop(child);
            drop(listeners);

            let mut secrets = std::fs::File::from(secrets_write);
            if let Err(err) = write_config(&document, &mut secrets) {
                fail(emitter, &format!("secrets.pipe: {err}"));
            }
            drop(secrets);

            // `§1.2`: a line only if the wait is actually slow (see
            // `wait_ready_with_line`).
            if let Err(reason) = wait_ready_with_line(emitter, &ready_read) {
                // Whatever dbproxy said on the way out is in the pipes init is
                // holding for stage 1, and a boot that fails with nothing but
                // "exited" is a boot nobody can debug (§8.1). On a *timeout* the
                // child is still alive and still holds the write ends, which is
                // why the drain is bounded (see `emit_child_output`).
                emit_child_output(emitter, &stdout_read, Stream::Stdout);
                emit_child_output(emitter, &stderr_read, Stream::Stderr);
                fail(emitter, &reason);
            }
            Some(DbproxyHandover {
                pid,
                events: events_read,
                stdout: stdout_read,
                stderr: stderr_read,
            })
        }
        Fork::Child => {
            // D6/B2: the *checked* program, not `host.dbproxy()`: a standalone
            // install whose own file carries the capabilities must run this role
            // as the capability-free copy, or the `execve` itself fails.
            let mut argv = reexec_argv(emitter, &Reexec::program(&placement.dbproxy));
            argv.push(cstring(emitter, "--role=dbproxy"));
            argv.push(cstring(
                emitter,
                format!("--secrets-fd={}", secrets_read.as_raw_fd()),
            ));
            argv.push(cstring(
                emitter,
                format!("--events-fd={}", events_write.as_raw_fd()),
            ));
            argv.push(cstring(
                emitter,
                format!("--ready-fd={}", ready_write.as_raw_fd()),
            ));
            // dbproxy is exec'd with an empty environment (§4), so §7.3's
            // `BLASTIT_SECCOMP` reaches it as an argument instead. Every install
            // runs the same image, so the flags do not change with it.
            argv.push(cstring(
                emitter,
                format!("--seccomp={}", u8::from(config.seccomp)),
            ));
            let outcome = child
                .clear_cloexec(&[])
                .and_then(|()| child.prepare())
                .and_then(|()| blastit_sys::drop_privileges(uid))
                .and_then(|()| harden_child(Signal::KILL));
            if let Err(err) = outcome {
                fail(emitter, &format!("dbproxy child: {err}"));
            }
            let _ = set_dumpable(false);
            match current_signal_mask().and_then(restore_signal_mask_in_child) {
                Ok(()) => {}
                Err(err) => fail(emitter, &format!("dbproxy child: {err}")),
            }
            // An empty environment: dbproxy's `/proc/<pid>/environ` is empty,
            // and the credentials arrive over the pipe it already holds (§4).
            crate::coverage::flush();
            let err = exec(
                &program(emitter, &Reexec::program(&placement.dbproxy)),
                &argv,
                &[],
            );
            fail(emitter, &format!("exec dbproxy: {err}"));
        }
    }
}

/// What stage 1 needs from the dbproxy handover (§4).
pub struct DbproxyHandover {
    /// dbproxy's pid, so stage 1 can tell its exit from a view's.
    pub pid: Pid,
    /// The read end of dbproxy's events pipe.
    pub events: OwnedFd,
    /// The read end of dbproxy's stdout pipe.
    pub stdout: OwnedFd,
    /// The read end of dbproxy's stderr pipe.
    pub stderr: OwnedFd,
}

/// Waits for dbproxy's ready byte until `deadline` (§4).
///
/// `Ok(true)` is the byte, `Ok(false)` the deadline, `Err` the end nobody can
/// retry — a failed `poll`, or the child exiting first.
fn wait_ready_until(ready: &OwnedFd, deadline: Deadline) -> Result<bool, String> {
    loop {
        if deadline.expired() {
            return Ok(false);
        }
        match wait_readable(ready.as_fd(), deadline.left()) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(err) => return Err(format!("waiting for dbproxy: {err}")),
        }
        match read_one(ready.as_fd()) {
            Ok(Some(_)) => return Ok(true),
            Ok(None) => return Err("dbproxy exited before it was ready".to_string()),
            Err(err) => return Err(format!("waiting for dbproxy: {err}")),
        }
    }
}

/// Waits for dbproxy's ready byte, printing the §1.2 waiting line **only** when
/// the wait is actually slow.
///
/// The ordinary boot is ready in a few milliseconds, and a line saying
/// "starting database proxy" above a banner that appears immediately beside
/// it is noise a developer reads as a stall. So the first [`SLOW_READY_LINE`]
/// gets no line at all; only a wait that outlives it — a slow host, a cold
/// page cache, a debugger — prints one and then keeps waiting inside the same
/// [`DBPROXY_READY_TIMEOUT`] budget. When the byte arrives, that line is rewritten
/// as `started database proxy` on a terminal that can rewrite it.
///
/// # Errors
///
/// [`wait_ready_with_line`]'s sentence, on the deadline the boot started with.
pub(super) fn wait_ready_with_line(emitter: &Emitter, ready: &OwnedFd) -> Result<(), String> {
    let budget = Deadline::after(DBPROXY_READY_TIMEOUT);
    if wait_ready_until(ready, Deadline::after(SLOW_READY_LINE))? {
        return Ok(());
    }
    let waiting = Waiting::begin(emitter, "database proxy");
    if wait_ready_until(ready, budget)? {
        waiting.finish(emitter);
        return Ok(());
    }
    Err(format!(
        "dbproxy did not report ready within {}s",
        DBPROXY_READY_TIMEOUT.as_secs_f32()
    ))
}

/// Prints what a child that died before reporting ready left in one of its
/// output pipes, as `app.output` events (§8.1).
///
/// This is the only place init reads a child's stdout or stderr itself: normally
/// stage 1 collects both, but a dbproxy that failed to start never gets that
/// far, and the reason it failed — a missing binary, a permission a dropped uid
/// does not have — is nothing but its own last words.
///
/// # Why the reads are non-blocking and bounded
///
/// A drain only *starts* once the wait for dbproxy's ready byte has failed, and
/// one of those failures is the timeout: there the child is very much alive and
/// still holds the write ends, so a plain read to `EOF` would block init
/// forever — turning a failure into a hang. The pipe is therefore switched to
/// non-blocking, and whatever has not arrived when [`CHILD_OUTPUT_TIMEOUT`] is
/// spent is not worth waiting for: init is on its way out.
pub(super) fn emit_child_output(emitter: &Emitter, fd: &OwnedFd, stream: Stream) {
    /// Largest amount of a failed child's output init will log.
    const MAX: usize = 8 * 1024;

    let deadline = Deadline::after(CHILD_OUTPUT_TIMEOUT);
    // Best effort: a pipe that cannot be switched is still read to its current
    // end, and the deadline below bounds that too.
    let _ = rustix::fs::fcntl_setfl(fd, rustix::fs::OFlags::NONBLOCK);
    let mut bytes = vec![0_u8; MAX];
    let mut total = 0;
    while total < MAX {
        match rustix::io::read(fd, &mut bytes[total..]) {
            Ok(0) => break,
            Ok(count) => total += count,
            Err(rustix::io::Errno::INTR) => {}
            Err(rustix::io::Errno::WOULDBLOCK) => {
                // Nothing there *yet*: the child may still be alive and about to
                // say something, so wait for it — but not past the deadline.
                if deadline.expired()
                    || !wait_readable(fd.as_fd(), deadline.left()).unwrap_or(false)
                {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    bytes.truncate(total);
    for line in String::from_utf8_lossy(&bytes).lines() {
        emitter
            .emit(&output_event(Component::Dbproxy, None, stream, line).with_level(Level::Error));
    }
}
