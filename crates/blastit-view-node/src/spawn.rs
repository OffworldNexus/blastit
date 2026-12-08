//! Forking a Node view process (ADR-0018 point 1).
//!
//! The fork runs the view child sequence ([`blastit_sys::child::enter`]: the
//! descriptors, the limits, the identity, the `View` seccomp filter), then execs
//! the pinned `node` **by descriptor** (`execveat` with `AT_EMPTY_PATH`, no path
//! resolved). The bootstrap and the shim are sealed memory files, inherited; only
//! the entry is named, by path. Nothing between the fork and the exec opens a file,
//! loads a library or reads the environment: those were all decided before the
//! fork, in the parent.

use std::ffi::CString;
use std::io;
use std::os::fd::{AsFd, AsRawFd, OwnedFd, RawFd};
use std::path::PathBuf;
use std::time::Instant;

use blastit_sys::child::{ChildIo, ChildPlan, child_exit};
use blastit_sys::{Fork, Pid, set_cloexec};
use blastit_view::LoadedReport;
use blastit_view::spawn::{ForkProtocol, Forker, SpawnContext};

use crate::runtime::{NodeMode, NodeRuntime};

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
    /// How the bootstrap runs the application. It is the mode the `runtime` was
    /// prepared in, and the fork refuses any other.
    pub mode: NodeMode,
    /// The dev-only loaded-file report end (`ADR-0014`), when the boot reloads.
    /// The view writes its module graph and the cold files it loaded there, and
    /// reads the supervisor's hot notices from the same descriptor.
    pub report: Option<LoadedReport>,
    /// A seam run in the child just before the exec, after every other child step. It
    /// exists so the critical suite can swap an object by name inside that window.
    /// **Tests only**: a non-`None` value is for the critical suites; production passes
    /// `None`, and the composition root never sets it.
    pub before_exec: Option<&'a dyn Fn()>,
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
    fork_child(spawn, forker, ChildGroup::Shared)
}

/// [`fork_node_view`] for the boot probe. The child leads its own process group, so
/// the probe's end ([`blastit_sys::end_probe`]) takes everything the entry started
/// with it, a `sleep` the entry spawned included (`#516`).
///
/// # Errors
///
/// As [`fork_node_view`].
pub fn fork_node_probe(spawn: NodeViewSpawn<'_>, forker: Forker<'_>) -> io::Result<ForkedNodeView> {
    fork_child(spawn, forker, ChildGroup::Own)
}

/// The exit status of a boot or save probe that never reached `node`: its setup or its exec failed.
/// That is the probe's own machinery, not the app's code, so the probe's classification reads this
/// status apart from the entry's own refusal (#679). Only probes exit with it.
pub(crate) const PROBE_NOT_STARTED: i32 = 125;

/// Where the forked child's process group comes from. A served view stays in the
/// boot's group, supervised by pid like every view; only the probe leads its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChildGroup {
    /// The served view: the boot's group.
    Shared,
    /// The boot probe: its own group, which the probe ends as a whole.
    Own,
}

fn fork_child(
    spawn: NodeViewSpawn<'_>,
    forker: Forker<'_>,
    group: ChildGroup,
) -> io::Result<ForkedNodeView> {
    let NodeViewSpawn {
        ctx,
        runtime,
        working_dir,
        env,
        protocol,
        mode,
        report,
        before_exec,
    } = spawn;
    if mode != runtime.mode() {
        return Err(io::Error::other(
            "the view's mode is not the mode its boot was prepared in",
        ));
    }
    // A boot probe checks the entry a save names, not the pin the views run from: that
    // pin moves only once the probe is ready (`NodeRuntime::commit_entry`).
    let verified = match group {
        ChildGroup::Shared => runtime.verify_pins(),
        ChildGroup::Own => runtime.verify_objects(),
    };
    verified.map_err(io::Error::other)?;
    let (view_end, scheduler_end) = blastit_sys::socketpair_stream()?;
    let (stdout_read, stdout_write) = blastit_sys::pipe()?;
    let (stderr_read, stderr_write) = blastit_sys::pipe()?;
    // The report end is kept open across the exec, and the parent drops its copy
    // when this function returns: only the view writes and reads that end.
    let report_source = report.as_ref().map(|report| report.source);
    let report_fd: Option<OwnedFd> = report.map(|report| OwnedFd::from(report.socket));
    let mut keep = vec![
        view_end.as_raw_fd(),
        runtime.node_fd().as_raw_fd(),
        runtime.bootstrap_fd().as_raw_fd(),
        runtime.shim_fd().as_raw_fd(),
    ];
    keep.extend(report_fd.as_ref().map(AsRawFd::as_raw_fd));
    let report_arg = report_fd
        .as_ref()
        .zip(report_source)
        .map(|(fd, source)| (fd.as_raw_fd(), source));
    let mut exec = NodeExec::new(
        runtime,
        view_end.as_raw_fd(),
        child_env(&env),
        mode,
        ctx.frame_limits.max_frame(),
        report_arg,
    )?;
    exec.before_exec = before_exec;
    let child_io = ChildIo {
        stdout: Some(stdout_write),
        stderr: Some(stderr_write),
        keep,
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
        Fork::Child => child_main(ctx, child_io, view_end, report_fd, exec, group),
    }
}

/// What the child execs: the runtime whose pinned `node` descriptor it runs, and its
/// argument vector and environment. The runtime is kept so the child can judge the held
/// shim once more before the exec.
struct NodeExec<'a> {
    runtime: &'a NodeRuntime,
    argv: Vec<CString>,
    env: Vec<(String, String)>,
    /// The test seam, run just before the exec (see [`NodeViewSpawn::before_exec`]).
    before_exec: Option<&'a dyn Fn()>,
}

impl<'a> NodeExec<'a> {
    /// `report` is the report end's descriptor and the source it speaks as.
    fn new(
        runtime: &'a NodeRuntime,
        view_fd: RawFd,
        env: Vec<(String, String)>,
        mode: NodeMode,
        frame_max: usize,
        report: Option<(RawFd, u16)>,
    ) -> io::Result<Self> {
        // `--preserve-symlinks-main` keeps `node` from resolving the bootstrap's
        // `/proc/self/fd/<n>` spelling; `--experimental-detect-module` runs the
        // extensionless sealed module as ESM.
        let mut words = vec![
            "node".to_owned(),
            "--disable-proto=delete".to_owned(),
            "--preserve-symlinks-main".to_owned(),
            "--experimental-detect-module".to_owned(),
            runtime.bootstrap_arg(),
            format!("--view-fd={view_fd}"),
            format!("--shim-fd={}", runtime.shim_fd().as_raw_fd()),
            format!("--mode={}", mode.flag()),
            format!("--frame-max={frame_max}"),
            // The surface the composition root decided (`blastit dev` or not): a flag, never the
            // environment. The bootstrap quotes an entry's own error only under `dev`.
            format!("--surface={}", runtime.surface().flag()),
        ];
        words.extend(
            runtime
                .entry_path()
                .map(|entry| format!("--entry={}", entry.display())),
        );
        // The folder Vite is imported from (`#578`): absolute, judged by stage 0 and stage 1's
        // search, and sent only by a Vite boot. A flag, never the environment.
        words.extend(
            runtime
                .vite_install()
                .map(|install| format!("--vite-install={}", install.display())),
        );
        // The Vite config a `dev` boot names (`#543`): a flag, never the environment.
        words.extend(
            runtime
                .vite_config()
                .map(|config| format!("--vite-config={}", config.display())),
        );
        // The Blastfile declares the Vite form (`entrypoint vite`, `#543`): the bootstrap words
        // its boot line by it. A valued flag, because the bootstrap reads only `--name=value`.
        if runtime.vite_declared() {
            words.push("--vite-declared=1".to_owned());
        }
        if let Some((fd, source)) = report {
            words.push(format!("--report={fd}:{source}"));
        }
        let argv = words
            .into_iter()
            .map(to_cstring)
            .collect::<io::Result<Vec<_>>>()?;
        Ok(Self {
            runtime,
            argv,
            env,
            before_exec: None,
        })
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
fn child_main(
    ctx: SpawnContext,
    child_io: ChildIo,
    view_end: OwnedFd,
    report_fd: Option<OwnedFd>,
    exec: NodeExec<'_>,
    group: ChildGroup,
) -> ! {
    let plan = ChildPlan {
        name: format!("view {}", ctx.route),
        io: child_io,
        privileges: ctx.privileges,
        filter: ctx.filter,
        // Only the boot probe leads its own group (`#516`); a served view is supervised
        // by pid, like every view, and stays in the boot's group.
        pgroup: group == ChildGroup::Own,
        mask: Some(ctx.mask),
    };
    // A probe that never reached `node` exits `PROBE_NOT_STARTED`, which only its classification
    // reads (#679); a served view keeps `1`, the status its suites pin.
    let not_started = if group == ChildGroup::Own {
        PROBE_NOT_STARTED
    } else {
        1
    };
    if let Err(message) = blastit_sys::child::enter(plan) {
        child_exit(&message, not_started);
    }
    // `view.chan` is inherited under the number the argument vector names.
    if let Err(err) = set_cloexec(view_end.as_fd(), false) {
        child_exit(
            &format!("view {}: view.chan: {err}", ctx.route),
            not_started,
        );
    }
    if let Some(report) = report_fd.as_ref()
        && let Err(err) = set_cloexec(report.as_fd(), false)
    {
        child_exit(&format!("view {}: report: {err}", ctx.route), not_started);
    }
    // The bootstrap and the shim are sealed memory files, which `node` runs and loads by
    // descriptor, so both stay open across the exec. Neither can change after the boot,
    // so the child has nothing to judge before `execveat`.
    if let Err(err) = set_cloexec(exec.runtime.bootstrap_fd(), false) {
        child_exit(
            &format!("view {}: bootstrap: {err}", ctx.route),
            not_started,
        );
    }
    if let Err(err) = set_cloexec(exec.runtime.shim_fd(), false) {
        child_exit(&format!("view {}: shim: {err}", ctx.route), not_started);
    }
    if let Some(hook) = exec.before_exec {
        hook();
    }
    let err = blastit_sys::exec_fd(exec.runtime.node_fd(), &exec.argv, &exec.env);
    child_exit(
        &format!("view {}: exec node: {err}", ctx.route),
        not_started,
    )
}
