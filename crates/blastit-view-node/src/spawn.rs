//! Forking a Node view process (ADR-0018 point 1).
//!
//! The fork runs the view child sequence ([`blastit_sys::child::enter`]: the
//! descriptors, the limits, the identity, the `View` seccomp filter), then execs
//! the pinned `node` with the bootstrap, the shim and the entry named by path and
//! the swapped environment. Nothing between the fork and the exec opens a file,
//! loads a library or reads the environment: those were all decided before the
//! fork, in the parent.

use std::ffi::CString;
use std::io;
use std::os::fd::{AsFd, AsRawFd, OwnedFd, RawFd};
use std::path::PathBuf;
use std::time::Instant;

use blastit_sys::child::{ChildIo, ChildPlan, child_exit};
use blastit_sys::{Fork, Pid, set_cloexec};
use blastit_view::spawn::{ForkProtocol, Forker, SpawnContext};

use crate::runtime::NodeRuntime;

/// Everything a Node view is forked from: the route's boot data, the pins it runs
/// from, the directory it starts in and the environment it is given.
pub struct NodeViewSpawn<'a> {
    /// The route's boot data, copied from the composition root's per-slot decision.
    pub ctx: SpawnContext,
    /// The pinned objects and the bootstrap for this boot.
    pub runtime: &'a NodeRuntime,
    /// The view's private scratch directory, which is the child's working directory
    /// (ADR-0018 F1: SvelteKit resolves its config from the working directory).
    pub working_dir: PathBuf,
    /// The swapped environment: the application sees this and nothing else. See
    /// [`child_env`] for the names it always drops.
    pub env: Vec<(String, String)>,
    /// The fork protocol the caller's image needs. The composition root decides it
    /// from the interpreter it has loaded (`InterpreterLive` only when CPython is
    /// live in this image); the forker refuses a pair that disagrees.
    pub protocol: ForkProtocol,
}

/// A freshly forked Node view, as the parent sees it.
pub struct ForkedNodeView {
    /// The new process.
    pub pid: Pid,
    /// The scheduler's end of `view.chan`.
    pub scheduler_end: OwnedFd,
    /// The read end of the view's stdout pipe.
    pub stdout: OwnedFd,
    /// The read end of the view's stderr pipe.
    pub stderr: OwnedFd,
    /// How long the fork took, in milliseconds.
    pub fork_ms: f64,
}

/// The environment a view's `node` starts with: the caller's, minus every name a
/// view must not inherit. That is `NODE_*` (the family `ALWAYS_STRIP` already
/// removes), the loader's `LD_*`, and Blastit's own `BLASTIT_*`. The composition
/// root strips them too; this is the second check, so a missed call site cannot
/// hand `NODE_OPTIONS` to a view.
#[must_use]
pub fn child_env(env: &[(String, String)]) -> Vec<(String, String)> {
    const DROPPED: [&str; 3] = ["NODE_", "LD_", "BLASTIT_"];
    env.iter()
        .filter(|(key, _)| {
            !key.is_empty() && !DROPPED.iter().any(|prefix| key.starts_with(*prefix))
        })
        .cloned()
        .collect()
}

/// Forks the Node view for `spawn`, or returns the error and leaves the process
/// as it was.
///
/// The pins are re-checked **before** the fork, so a replaced file is an error the
/// parent reports rather than a child that dies on its own. `forker` is the
/// composition root's fork and runs under `spawn.protocol`.
///
/// # Errors
///
/// [`io::Error`] when a pin no longer holds, a socketpair or pipe cannot be
/// created, a path or flag holds a NUL byte, or the forker refuses.
pub fn fork_node_view(spawn: NodeViewSpawn<'_>, forker: Forker<'_>) -> io::Result<ForkedNodeView> {
    let NodeViewSpawn {
        ctx,
        runtime,
        working_dir,
        env,
        protocol,
    } = spawn;
    runtime.verify_pins().map_err(io::Error::other)?;
    let (view_end, scheduler_end) = blastit_sys::socketpair_stream()?;
    let (stdout_read, stdout_write) = blastit_sys::pipe()?;
    let (stderr_read, stderr_write) = blastit_sys::pipe()?;
    let exec = NodeExec::new(runtime, view_end.as_raw_fd(), child_env(&env))?;
    let child_io = ChildIo {
        stdout: Some(stdout_write),
        stderr: Some(stderr_write),
        keep: vec![view_end.as_raw_fd(), runtime.node_fd()],
        limits: ctx.rlimits,
        working_dir: Some(working_dir),
    };

    let started = Instant::now();
    let fork = forker(protocol)?;
    let fork_ms = started.elapsed().as_secs_f64() * 1000.0;

    match fork {
        Fork::Parent(pid) => Ok(ForkedNodeView {
            pid,
            scheduler_end,
            stdout: stdout_read,
            stderr: stderr_read,
            fork_ms,
        }),
        Fork::Child => child_main(ctx, child_io, view_end, exec),
    }
}

/// What the child execs: the pinned `node`, its argument vector and environment.
struct NodeExec {
    path: CString,
    argv: Vec<CString>,
    env: Vec<(String, String)>,
}

impl NodeExec {
    fn new(runtime: &NodeRuntime, view_fd: RawFd, env: Vec<(String, String)>) -> io::Result<Self> {
        let words = [
            "node".to_owned(),
            "--disable-proto=delete".to_owned(),
            runtime.bootstrap_path().display().to_string(),
            format!("--view-fd={view_fd}"),
            format!("--shim={}", runtime.shim_path().display()),
            format!("--entry={}", runtime.entry_path().display()),
        ];
        let argv = words
            .into_iter()
            .map(to_cstring)
            .collect::<io::Result<Vec<_>>>()?;
        let path = to_cstring(runtime.node_exec_path().display().to_string())?;
        Ok(Self { path, argv, env })
    }
}

fn to_cstring(text: String) -> io::Result<CString> {
    CString::new(text).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "a path or flag holds a NUL byte",
        )
    })
}

/// Everything the child does after the fork. Never returns.
fn child_main(ctx: SpawnContext, child_io: ChildIo, view_end: OwnedFd, exec: NodeExec) -> ! {
    let plan = ChildPlan {
        name: format!("view {}", ctx.route),
        io: child_io,
        privileges: ctx.privileges,
        filter: ctx.filter,
        // A Node view is supervised by pid, like every view: not a group leader.
        pgroup: false,
        mask: Some(ctx.mask),
    };
    if let Err(message) = blastit_sys::child::enter(plan) {
        child_exit(&message, 1);
    }
    // `view.chan` is inherited under the number the argument vector names.
    if let Err(err) = set_cloexec(view_end.as_fd(), false) {
        child_exit(&format!("view {}: view.chan: {err}", ctx.route), 1);
    }
    let err = blastit_sys::exec(&exec.path, &exec.argv, &exec.env);
    child_exit(&format!("view {}: exec node: {err}", ctx.route), 1)
}
