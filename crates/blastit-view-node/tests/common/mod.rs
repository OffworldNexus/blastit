//! Fixtures for the Node view's critical suites: the host's `node`, the built
//! shim, a fresh scratch directory, the launcher and the `view.chan` driver.
//!
//! The suites run over real `UnixStream` pairs and real `blastit-frame` bytes,
//! against the real `node` and the real addon. Nothing here is a mock.
//!
//! Every suite is `harness = false`: [`blastit_sys::fork`] refuses a process with
//! more than one thread, and libtest runs each test on a thread of its own. The
//! main thread runs the cases in order, so the fork is the only thread the
//! process has.

#![allow(dead_code)]

pub mod cost;

use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use blastit_frame::{Decoder, DoneOutcome, Frame, Limits, ReqHead, Scheme};
use blastit_sys::child::{Filter, Privileges};
use blastit_sys::{ExitStatus, Pid, Rlimits, SeccompRole, current_signal_mask, fork};
use blastit_testkit::wait;
use blastit_view::spawn::{ForkProtocol, SpawnContext};
use blastit_view_node::{
    BootIdentity, MIN_NODE_MAJOR, NodeMode, NodeRuntime, NodeViewSpawn, fork_node_view, node_major,
};

/// The `node` every suite runs (a `0755` scratch copy, see [`sealed_node`]) and the
/// addon `make node-shim` built.
pub struct Host {
    /// The scratch copy of the host's `node` that every suite runs. Its mode is
    /// `0755` whatever the host's binary carries, so a production refusal on the
    /// binary's own mode (`777`, `775`) never answers before the rule a case tests.
    pub node: PathBuf,
    /// The Node major the copy is, so a multi-major run names the line it ran on.
    pub major: u32,
    /// The napi-rs addon the bootstrap loads.
    pub shim: PathBuf,
    /// The scratch directory holding [`Host::node`]: removed when the run passes,
    /// kept for evidence when a case fails.
    sealed_dir: PathBuf,
}

/// One case: a name for the report and the function that runs it.
pub type Case = fn(&Host) -> Result<(), String>;

/// How long a frame from the view, or a view's exit, may take. A Node view under
/// a loaded host can take far longer to start and answer than on an idle one, so
/// this bound is generous and every wait on it ends on the real event.
pub const WAIT_LIMIT: Duration = Duration::from_secs(120);

/// The host's `node` and shim. A host with no `node` 22 or newer is an error, not a
/// skip: these suites are the Node view's only proof, and a silent pass would be
/// an empty one.
pub fn host() -> Result<Host, String> {
    let probed = find_node()?;
    let shim = checked_shim()?;
    let major =
        node_version(&probed).ok_or_else(|| format!("{} has no version", probed.display()))?;
    let (node, sealed_dir) = sealed_node(&probed)?;
    Ok(Host {
        node,
        major,
        shim,
        sealed_dir,
    })
}

/// One host per Node major this machine has at `MIN_NODE_MAJOR` or newer: the first
/// usable `node` of each major, in candidate order (the newest `~/.nvm` install first).
/// `BLASTIT_NODE`, when set, is the only host.
pub fn hosts() -> Result<Vec<Host>, String> {
    let shim = checked_shim()?;
    let candidates = match std::env::var_os("BLASTIT_NODE") {
        Some(explicit) => vec![PathBuf::from(explicit)],
        None => candidates(),
    };
    let mut majors = Vec::new();
    let mut hosts = Vec::new();
    for candidate in candidates {
        let Some(major) = node_version(&candidate).filter(|major| *major >= MIN_NODE_MAJOR) else {
            continue;
        };
        if majors.contains(&major) {
            continue;
        }
        majors.push(major);
        let (node, sealed_dir) = sealed_node(&candidate)?;
        hosts.push(Host {
            node,
            major,
            shim: shim.clone(),
            sealed_dir,
        });
    }
    if hosts.is_empty() {
        return Err(format!("no Node {MIN_NODE_MAJOR}+ on this host"));
    }
    Ok(hosts)
}

fn checked_shim() -> Result<PathBuf, String> {
    let shim = shim_path();
    if shim.is_file() {
        Ok(shim)
    } else {
        Err(format!(
            "no Node shim at {}: run `make node-shim` first",
            shim.display()
        ))
    }
}

/// Copies `host_node` into a fresh scratch directory and sets the copy to `0755`.
/// The host's own binary is only read, never chmodded, so the mode a runner gives
/// it (`777` on a hosted runner) is not a variable in any suite. Returns the copy
/// and its directory.
pub fn sealed_node(host_node: &Path) -> Result<(PathBuf, PathBuf), String> {
    let dir = scratch("sealed-node")?;
    let node = dir.join("node");
    fs::copy(host_node, &node).map_err(|err| format!("copy {}: {err}", host_node.display()))?;
    fs::set_permissions(&node, fs::Permissions::from_mode(0o755))
        .map_err(|err| format!("chmod {}: {err}", node.display()))?;
    Ok((node, dir))
}

/// Runs `cases` in order on this thread, ends the run's `node` copy (removed when
/// every case passes, kept for evidence otherwise), and exits non-zero if any case
/// fails.
pub fn run(cases: &[(&str, Case)], host: &Host) {
    run_all(cases, std::slice::from_ref(host));
}

/// [`run`] for every host in turn: each case runs once per host, and a line names the
/// Node major it ran on. Every host's copy is ended the same way, then the run exits
/// non-zero if any case failed.
pub fn run_all(cases: &[(&str, Case)], hosts: &[Host]) {
    let mut failed = 0_usize;
    for host in hosts {
        for (name, case) in cases {
            match case(host) {
                Ok(()) => println!("ok   {name} (node {})", host.major),
                Err(reason) => {
                    println!("FAIL {name} (node {}): {reason}", host.major);
                    failed += 1;
                }
            }
        }
        // The cases return their verdict instead of panicking, and this runs on the
        // main thread, so the verdict is passed rather than read from `panicking()`.
        blastit_testkit::scratch::finish(&host.sealed_dir, "node-view", failed == 0);
    }
    if failed > 0 {
        std::process::exit(1);
    }
}

/// The `node` the suites run. `BLASTIT_NODE` is the answer when it is set, and it
/// must be Node 22 or newer. Otherwise: the first `node` on `PATH`, then the newest
/// `~/.nvm` install, whose `--version` must be `MIN_NODE_MAJOR` or newer.
fn find_node() -> Result<PathBuf, String> {
    const HINT: &str =
        "install Node 22 or newer (`nvm install 22`) or set BLASTIT_NODE to a Node 22+ binary";
    if let Some(explicit) = std::env::var_os("BLASTIT_NODE") {
        let path = PathBuf::from(&explicit);
        return if node_version(&path).is_some_and(|major| major >= MIN_NODE_MAJOR) {
            Ok(path)
        } else {
            Err(format!(
                "BLASTIT_NODE={} is not a Node {MIN_NODE_MAJOR}+ binary; {HINT}",
                path.display()
            ))
        };
    }
    candidates()
        .into_iter()
        .find(|candidate| node_version(candidate).is_some_and(|major| major >= MIN_NODE_MAJOR))
        .ok_or_else(|| format!("no Node {MIN_NODE_MAJOR}+ on this host; {HINT}"))
}

fn candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(path) = std::env::var_os("PATH") {
        out.extend(std::env::split_paths(&path).map(|dir| dir.join("node")));
    }
    if let Some(home) = std::env::var_os("HOME") {
        let root = Path::new(&home).join(".nvm/versions/node");
        if let Ok(entries) = fs::read_dir(root) {
            let mut versions: Vec<PathBuf> = entries
                .flatten()
                .map(|entry| entry.path().join("bin/node"))
                .collect();
            versions.sort();
            versions.reverse();
            out.extend(versions);
        }
    }
    out
}

fn node_version(path: &Path) -> Option<u32> {
    let output = Command::new(path).arg("--version").output().ok()?;
    node_major(&String::from_utf8_lossy(&output.stdout))
}

fn shim_path() -> PathBuf {
    let libc = if cfg!(target_env = "musl") {
        "musl"
    } else {
        "gnu"
    };
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/node-shim")
        .join(format!(
            "libblastit_node-{}-{libc}.node",
            std::env::consts::ARCH
        ))
}

/// A fresh directory for one case, under cargo's per-target scratch space. The
/// process id and the clock make the name unique, so a run never reuses a
/// directory a previous run sealed `0555`.
pub fn scratch(name: &str) -> Result<PathBuf, String> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("node-view-{name}-{}-{nanos}", std::process::id()));
    blastit_testkit::fs::create_dirs(&dir)
        .map_err(|err| format!("create {}: {err}", dir.display()))?;
    Ok(dir)
}

/// `N` uids a view could run as, none of them `caller` (this process's `geteuid()`), its
/// group, or root: the first ones above `caller` that are not those.
///
/// A test that creates a file or folder owned by `caller` and then boots a view as a uid
/// the owner rule judges is refused when that uid is `caller`'s own: a pin the view uid
/// owns is refused. So a route uid cannot be a fixed number. On a runner whose uid is
/// 1001, a route uid of 1001 refused every fixture the test made, while the same test
/// passed on a developer's uid 1000.
#[must_use]
pub fn route_uids<const N: usize>(caller: u32) -> [u32; N] {
    let group = rustix::process::getgid().as_raw();
    let mut out = [0_u32; N];
    let mut next = caller.wrapping_add(1);
    for slot in &mut out {
        while next == 0 || next == caller || next == group {
            next = next.wrapping_add(1);
        }
        *slot = next;
        next = next.wrapping_add(1);
    }
    out
}

/// Writes `source` to `path`, creating its parent directories.
pub fn write_file(path: &Path, source: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        blastit_testkit::fs::create_dirs(parent)
            .map_err(|err| format!("create {}: {err}", parent.display()))?;
    }
    fs::write(path, source).map_err(|err| format!("write {}: {err}", path.display()))
}

/// The runtime for one boot: the entry at `entry`, and the host's `node` and shim.
pub fn prepare(host: &Host, entry: &Path) -> Result<NodeRuntime, String> {
    prepare_with(host, entry, &host.shim, NodeMode::Serve)
}

/// [`prepare`] for a boot in `mode`: a `blastit dev` view with Vite prepares in
/// [`NodeMode::Vite`].
pub fn prepare_in(host: &Host, entry: &Path, mode: NodeMode) -> Result<NodeRuntime, String> {
    prepare_with(host, entry, &host.shim, mode)
}

/// [`prepare_in`] for a Vite boot whose views import Vite from `install`, the folder the
/// fixture installs `node_modules/vite` in (`#578`), which need not be the entry's folder.
pub fn prepare_vite_in(host: &Host, entry: &Path, install: &Path) -> Result<NodeRuntime, String> {
    let identity = BootIdentity {
        privileges: Privileges::Shared,
        init_uid: rustix::process::geteuid().as_raw(),
    };
    let vite = blastit_view_node::ViteBoot::Shortcut { install };
    NodeRuntime::prepare_in_mode(&host.node, &host.shim, entry, identity, Some(vite))
        .map_err(|err| err.to_string())
}

/// [`prepare`] with the napi shim at `shim` instead of the host's, so a case can swap
/// its own copy.
pub fn prepare_shim(host: &Host, entry: &Path, shim: &Path) -> Result<NodeRuntime, String> {
    prepare_with(host, entry, shim, NodeMode::Serve)
}

fn prepare_with(
    host: &Host,
    entry: &Path,
    shim: &Path,
    mode: NodeMode,
) -> Result<NodeRuntime, String> {
    // The boot is this process: `Shared` keeps its uid, and the owner rule judges the
    // files against it.
    let identity = BootIdentity {
        privileges: Privileges::Shared,
        init_uid: rustix::process::geteuid().as_raw(),
    };
    // A Vite boot runs from the folder its fixture's `node_modules/vite` sits in, which is the
    // entry's own folder: the project the fixture installs (`#578`).
    let vite = (mode == NodeMode::Vite).then(|| blastit_view_node::ViteBoot::Shortcut {
        install: entry.parent().unwrap_or(entry),
    });
    NodeRuntime::prepare_in_mode(&host.node, shim, entry, identity, vite)
        .map_err(|err| err.to_string())
}

/// The environment a view is started with: a `DATABASE_URL` that names the proxy
/// socket and carries no password, and a `PATH`. The composition root builds this
/// in production; here it is the swapped environment itself.
pub fn swapped_env() -> Vec<(String, String)> {
    vec![
        (
            "DATABASE_URL".to_owned(),
            "postgres://blastit@/app?host=/run/blastit/proxy.sock".to_owned(),
        ),
        ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
    ]
}

/// A forked view and the parent's ends of its channels.
pub struct Launched {
    /// The view's process.
    pub pid: Pid,
    /// The scheduler's end of `view.chan`.
    pub wire: Wire,
    /// The view's stdout, kept open so the view never writes into a closed pipe.
    pub stdout: OwnedFd,
    /// The view's stderr, read back as a file.
    pub stderr: File,
}

/// Forks a Node view for `runtime` in the shared identity and the `View` filter.
pub fn launch(
    runtime: &NodeRuntime,
    work: &Path,
    env: Vec<(String, String)>,
) -> Result<Launched, String> {
    launch_hooked(runtime, work, env, &|| {})
}

/// [`launch`] with `before_fork` run after the parent has checked the pins and before
/// the fork. A hook that swaps a pinned object here is the window between the parent's
/// verification and the child's exec, which the child's own check must close.
pub fn launch_hooked(
    runtime: &NodeRuntime,
    work: &Path,
    env: Vec<(String, String)>,
    before_fork: &dyn Fn(),
) -> Result<Launched, String> {
    launch_gated(runtime, work, env, before_fork, None)
}

/// [`launch_hooked`] with a second seam: `before_exec` runs in the child after its
/// last check and before the exec (`NodeViewSpawn::before_exec`), the window the
/// by-name swaps are made in.
pub fn launch_gated(
    runtime: &NodeRuntime,
    work: &Path,
    env: Vec<(String, String)>,
    before_fork: &dyn Fn(),
    before_exec: Option<&dyn Fn()>,
) -> Result<Launched, String> {
    blastit_testkit::fs::create_dirs(work)
        .map_err(|err| format!("create {}: {err}", work.display()))?;
    let ctx = SpawnContext {
        route: "app".to_owned(),
        uid: rustix::process::getuid().as_raw(),
        frame_limits: Limits::default(),
        rlimits: Rlimits {
            nofile: Some(1024),
            ..Rlimits::default()
        },
        privileges: Privileges::Shared,
        filter: Filter::Seccomp(SeccompRole::View { egress: false }),
        egress: false,
        mask: current_signal_mask().map_err(|err| err.to_string())?,
    };
    let forker = |_: ForkProtocol| {
        before_fork();
        fork()
    };
    let forked = fork_node_view(
        NodeViewSpawn {
            ctx,
            runtime,
            working_dir: work.to_path_buf(),
            env,
            protocol: ForkProtocol::NoInterpreter,
            mode: runtime.mode(),
            report: None,
            before_exec,
        },
        &forker,
    )
    .map_err(|err| format!("fork the view: {err}"))?;
    Ok(Launched {
        pid: forked.pid,
        wire: Wire::new(forked.scheduler_end)?,
        stdout: forked.stdout,
        stderr: File::from(forked.stderr),
    })
}

/// Waits for `pid` to exit, or fails after `timeout`.
pub fn wait_exit(pid: Pid, timeout: Duration) -> Result<ExitStatus, String> {
    let raw = rustix::process::Pid::from_raw(pid.as_raw())
        .ok_or_else(|| "the view pid is not positive".to_owned())?;
    let deadline = Instant::now() + timeout;
    // `until` gets one step more than `timeout`, so its own panic cannot fire before the
    // probe reports the deadline as an `Err`.
    wait::until(
        timeout + Duration::from_millis(10),
        "the view's exit",
        || {
            match rustix::process::waitpid(Some(raw), rustix::process::WaitOptions::NOHANG) {
                Ok(Some((_, status))) => {
                    return Ok(ExitStatus::from_raw(status.as_raw())
                        .ok_or_else(|| "the view stopped instead of exiting".to_owned()));
                }
                Ok(None) => {}
                // `WNOHANG` does not block, but a signal may still interrupt the call.
                Err(rustix::io::Errno::INTR) => {}
                Err(err) => return Ok(Err(format!("waitpid {pid}: {err}"))),
            }
            if Instant::now() > deadline {
                return Ok(Err(format!("view {pid} did not exit within {timeout:?}")));
            }
            Err("still running".to_owned())
        },
    )
}

/// Kills the view and reaps it. A view that already exited is not an error.
pub fn kill_and_reap(pid: Pid) {
    if let Some(raw) = rustix::process::Pid::from_raw(pid.as_raw()) {
        let _ = rustix::process::kill_process(raw, rustix::process::Signal::KILL);
        let _ = rustix::process::waitpid(Some(raw), rustix::process::WaitOptions::empty());
    }
}

/// A `REQ_HEAD` for a request from a client at `203.0.113.7`.
pub fn head(method: &str, target: &str, headers: &[(&str, &str)]) -> Frame {
    Frame::ReqHead(ReqHead {
        method: method.as_bytes().to_vec(),
        target: target.as_bytes().to_vec(),
        headers: headers
            .iter()
            .map(|(name, value)| (name.as_bytes().to_vec(), value.as_bytes().to_vec()))
            .collect(),
        remote_addr: "203.0.113.7".to_owned(),
        scheme: Scheme::Http,
        server_name: "app.test".to_owned(),
        server_port: 80,
        peer_addr: "127.0.0.1:50000".to_owned(),
    })
}

/// What the view answered on one stream.
#[derive(Debug, Default)]
pub struct Reply {
    /// The status of `RESP_HEAD`, or `0` if no head arrived.
    pub status: u16,
    /// The headers of `RESP_HEAD`, lossily decoded.
    pub headers: Vec<(String, String)>,
    /// Every `RESP_BODY` byte, in order.
    pub body: Vec<u8>,
    /// Whether `RESP_ABORT` arrived.
    pub aborted: bool,
    /// The `DONE` outcome that closed the stream.
    pub done: Option<DoneOutcome>,
    /// The CPU of every `COST` the stream carried, summed (ADR-0018 point 7).
    pub cost: u64,
    /// Every frame of the stream in the order the view sent it, `COST` frames included.
    pub steps: Vec<cost::Step>,
}

/// The parent's end of `view.chan`: real frames over a real socket.
pub struct Wire {
    stream: UnixStream,
    decoder: Decoder,
}

impl Wire {
    fn new(fd: OwnedFd) -> Result<Self, String> {
        let stream = UnixStream::from(fd);
        stream
            .set_read_timeout(Some(WAIT_LIMIT))
            .map_err(|err| err.to_string())?;
        Ok(Self {
            stream,
            decoder: Decoder::new(Limits::default()),
        })
    }

    /// Writes one frame on stream `id`.
    pub fn send(&mut self, frame: &Frame, id: u32) -> Result<(), String> {
        let mut bytes = Vec::new();
        Limits::default()
            .encode(frame, id, &mut bytes)
            .map_err(|err| err.to_string())?;
        self.stream
            .write_all(&bytes)
            .map_err(|err| format!("view.chan write: {err}"))
    }

    /// Writes raw bytes to `view.chan`: for the frames the canonical codec refuses
    /// to build, so a malformed frame can still reach the view.
    pub fn send_raw(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.stream
            .write_all(bytes)
            .map_err(|err| format!("view.chan write: {err}"))
    }

    /// The next frame the view sent, with its stream id.
    pub fn recv(&mut self) -> Result<(u32, Frame), String> {
        loop {
            if let Some(next) = self.decoder.next_frame().map_err(|err| err.to_string())? {
                return Ok(next);
            }
            let mut buf = vec![0_u8; 64 * 1024];
            let read = loop {
                match self.stream.read(&mut buf) {
                    Ok(read) => break read,
                    Err(err) if err.kind() == ErrorKind::Interrupted => {}
                    Err(err)
                        if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                    {
                        return Err(format!("no frame from the view within {WAIT_LIMIT:?}"));
                    }
                    Err(err) => return Err(format!("view.chan read: {err}")),
                }
            };
            if read == 0 {
                return Err("view.chan closed before the expected frame".to_owned());
            }
            self.decoder.push(&buf[..read]);
        }
    }

    /// Asserts the view sends nothing for `within`. A frame that arrives in that time is
    /// the error, so a test can see a message the view sent before its credit allowed.
    /// A signal's `EINTR` is retried with the time that is left, so the window stays
    /// `within` long.
    pub fn quiet_for(&mut self, within: Duration) -> Result<(), String> {
        if let Some((id, frame)) = self.decoder.next_frame().map_err(|err| err.to_string())? {
            return Err(format!(
                "the view sent on stream {id} while quiet: {frame:?}"
            ));
        }
        let deadline = Instant::now() + within;
        let mut buf = vec![0_u8; 64 * 1024];
        let outcome = loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break Ok(());
            }
            self.stream
                .set_read_timeout(Some(left))
                .map_err(|err| err.to_string())?;
            match self.stream.read(&mut buf) {
                Err(err) if err.kind() == ErrorKind::Interrupted => {}
                Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    break Ok(());
                }
                Ok(0) => break Err("view.chan closed while the view was quiet".to_owned()),
                Ok(read) => {
                    self.decoder.push(&buf[..read]);
                    break match self.decoder.next_frame() {
                        Ok(Some((id, frame))) => Err(format!(
                            "the view sent on stream {id} while quiet: {frame:?}"
                        )),
                        _ => Err("the view sent bytes while quiet".to_owned()),
                    };
                }
                Err(err) => break Err(format!("view.chan read: {err}")),
            }
        };
        self.stream
            .set_read_timeout(Some(WAIT_LIMIT))
            .map_err(|err| err.to_string())?;
        outcome
    }

    /// Reads the frames of stream `id` up to its `DONE`.
    pub fn reply(&mut self, id: u32) -> Result<Reply, String> {
        let mut reply = Reply::default();
        loop {
            let (frame_id, frame) = self.recv()?;
            if frame_id != id {
                continue;
            }
            if cost::apply(&mut reply, id, frame)? {
                return Ok(reply);
            }
        }
    }

    /// Waits for the view's `READY`, the barrier after its entry is imported.
    pub fn ready(&mut self) -> Result<(), String> {
        match self.recv()? {
            (0, Frame::Ready) => Ok(()),
            (id, frame) => Err(format!("expected READY, got stream {id}: {frame:?}")),
        }
    }
}

/// Stderr of the view, read to its end. Bounded by the view's own exit.
pub fn stderr_text(mut stderr: File) -> String {
    let mut text = String::new();
    let _ = stderr.read_to_string(&mut text);
    text
}
