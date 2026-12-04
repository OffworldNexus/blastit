//! The forks stage 1 makes before any interpreter exists (§2.1): `http`, unless a
//! reload cycle adopted it, and the dbproxy stage 0 handed over. Each is recorded
//! in the component table the supervisor reads.

use std::collections::BTreeMap;
use std::net::TcpListener;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};

use blastit_events::Component;
use blastit_frame::Limits;
use blastit_manifest::UidLayout;
use blastit_sys::{Pid, SignalMask};

use crate::child::ChildIo;
use crate::config::Config;
use crate::dev_learn::Dev;
use crate::logs::Emitter;
use crate::py::PyForkHooks;
use crate::roles::HttpFds;
use crate::stage1::spawn::{HttpFork, component_limits, fork_http, http_config, pair_ok, pipe_ok};
use crate::stage1::{Adoption, fail};
use crate::supervise::ComponentPipes;

/// What every fork of one boot shares, borrowed from the composition root.
#[derive(Clone, Copy)]
pub(super) struct Launch<'a> {
    /// Where a refused fork is reported.
    pub(super) emitter: &'a Emitter,
    /// The `blastit dev` runtime root, when this is a dev boot (`R20`).
    pub(super) dev: Option<&'a Dev>,
    /// The configuration, already parsed.
    pub(super) config: &'a Config,
    /// The uid layout production drops each component to.
    pub(super) layout: &'a UidLayout,
    /// Frame limits of every channel.
    pub(super) limits: Limits,
    /// The mask to put back in every child.
    pub(super) mask: SignalMask,
    /// The `PyOS_*Fork` hooks: `None` in the `Embed` boot, whose forks precede the load.
    pub(super) hooks: Option<PyForkHooks<'a>>,
}

/// Records the `http` a reload cycle adopted: its pid and pipes, and the
/// scheduler's end of `http.chan` it returns (§4.6 step 6).
pub(super) fn adopted_http(
    adoption: &Adoption,
    components: &mut BTreeMap<i32, (Component, ComponentPipes)>,
) -> OwnedFd {
    let http = &adoption.http;
    components.insert(
        http.pid,
        (
            Component::Http,
            ComponentPipes {
                // SAFETY: the adoption document named descriptors this
                // image inherited with `FD_CLOEXEC` cleared; ownership
                // is taken here once, as stage 0's own handover is.
                events: unsafe { OwnedFd::from_raw_fd(http.events) },
                stdout: unsafe { OwnedFd::from_raw_fd(http.stdout) },
                stderr: unsafe { OwnedFd::from_raw_fd(http.stderr) },
            },
        ),
    );
    if let Some(dbproxy) = &adoption.dbproxy {
        components.insert(
            dbproxy.pid,
            (
                Component::Dbproxy,
                ComponentPipes {
                    events: unsafe { OwnedFd::from_raw_fd(dbproxy.events) },
                    stdout: unsafe { OwnedFd::from_raw_fd(dbproxy.stdout) },
                    stderr: unsafe { OwnedFd::from_raw_fd(dbproxy.stderr) },
                },
            ),
        );
    }
    unsafe { OwnedFd::from_raw_fd(adoption.chan) }
}

/// Forks `http` on this boot's listener, records it, and returns the scheduler's
/// end of `http.chan`.
pub(super) fn fork_http_child(
    launch: Launch<'_>,
    listener: &TcpListener,
    components: &mut BTreeMap<i32, (Component, ComponentPipes)>,
) -> OwnedFd {
    let Launch {
        emitter,
        dev,
        config,
        layout,
        limits,
        mask,
        hooks,
    } = launch;
    let (http_end, http_chan) = pair_ok(emitter, dev, "http.chan");
    let (http_out_read, http_out_write) = pipe_ok(emitter, dev, "http stdout");
    let (http_err_read, http_err_write) = pipe_ok(emitter, dev, "http stderr");
    let (http_ev_read, http_ev_write) = pipe_ok(emitter, dev, "http events");
    let drop_http = if dev.is_some() {
        None
    } else {
        Some(layout.http())
    };
    let http_pid = match fork_http(HttpFork {
        child: ChildIo {
            stdout: Some(http_out_write),
            stderr: Some(http_err_write),
            keep: vec![
                listener.as_raw_fd(),
                http_end.as_raw_fd(),
                http_ev_write.as_raw_fd(),
            ],
            limits: component_limits(config),
            working_dir: None,
        },
        fds: HttpFds {
            listener: listener.as_raw_fd(),
            chan: http_end.as_raw_fd(),
            events: http_ev_write.as_raw_fd(),
        },
        cfg: http_config(config, limits),
        uid: drop_http,
        mask,
        seccomp: config.seccomp,
        hooks,
    }) {
        Ok(pid) => pid,
        Err(err) => fail(emitter, dev, &format!("forking http: {err}")),
    };
    // The parent keeps only the read ends, and never the listening
    // socket.
    drop(http_end);
    drop(http_ev_write);
    components.insert(
        http_pid.as_raw(),
        (
            Component::Http,
            ComponentPipes {
                events: http_ev_read,
                stdout: http_out_read,
                stderr: http_err_read,
            },
        ),
    );
    http_chan
}

/// Records the dbproxy stage 0 forked and handed over on the command line: its
/// pid and the read ends of its three pipes.
pub(super) fn handed_dbproxy(
    pid: Option<i32>,
    events: Option<RawFd>,
    stdout: Option<RawFd>,
    stderr: Option<RawFd>,
    components: &mut BTreeMap<i32, (Component, ComponentPipes)>,
) {
    if let (Some(pid), Some(events), Some(stdout), Some(stderr)) = (pid, events, stdout, stderr)
        && let Some(pid) = Pid::from_raw(pid)
    {
        components.insert(
            pid.as_raw(),
            (
                Component::Dbproxy,
                ComponentPipes {
                    // SAFETY: stage 0 cleared `FD_CLOEXEC` on exactly these
                    // descriptors; this process owns them.
                    events: unsafe { OwnedFd::from_raw_fd(events) },
                    stdout: unsafe { OwnedFd::from_raw_fd(stdout) },
                    stderr: unsafe { OwnedFd::from_raw_fd(stderr) },
                },
            ),
        );
    }
}
