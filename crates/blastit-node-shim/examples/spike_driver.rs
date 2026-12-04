//! SPIKE (ADR-0018 S0), not shipped: the supervisor side of the S0 evidence.
//!
//! It plays stage 1 for one view: a `socketpair` view.chan, a fork, a
//! [`ChildPlan`] with the same-uid `Shared` identity (no root on this host, so
//! the `dev` path) and `Filter::Seccomp(SeccompRole::View { egress: false })`,
//! then `execveat` of the pinned `node` by descriptor with a swapped environment.
//! It then speaks view.chan and prints one JSON report on stdout.
//!
//! Scenarios: `http` and `ws` (pass 1), `get` (one request), `idle` (READY, then
//! nothing: the census baseline) and `dev` (pass 2). `dev` is the HTTP front and
//! the ADR's supervisor role: it listens on loopback, runs a real `ws` client
//! (`client/hmr-client.mjs`) against it, frames the client's websocket into
//! WS_* messages, and, when Vite announces `connected`, writes the hot file's
//! path back on the dev-report descriptor (ADR-0018 point 6).
//!
//! The credential never reaches the view: it is read from a `0600` file into
//! this process only, the way a stage-0 supervisor would hold it for dbproxy.

// The spike's frame codes and RFC 6455 framing, included by path: this binary
// must not link the napi addon (see the `node` feature in Cargo.toml).
#[allow(dead_code)]
#[path = "../src/spike_wire.rs"]
mod spike_wire;
#[allow(dead_code)]
#[path = "../src/ws.rs"]
mod ws;

use std::collections::HashSet;
use std::ffi::CString;
use std::fs::{self, File, Permissions};
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::fd::{AsFd, AsRawFd, OwnedFd, RawFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use base64::Engine;
use blastit_frame::{Decoder, DoneOutcome, Frame, Limits, ReqHead, Scheme};
use blastit_sys::child::{ChildIo, ChildPlan, Filter, Privileges, child_exit, enter};
use blastit_sys::{Fork, Rlimits, SeccompRole, dup_onto, fork, socketpair_stream};
use rustix::io::fcntl_dupfd_cloexec;
use rustix::process::{Pid, WaitOptions, waitpid};
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use spike_wire::{KIND_BYTES, KIND_CLOSE, KIND_TEXT, Spike};

type Res<T> = Result<T, String>;

/// The descriptor the bootstrap reads view.chan from.
const VIEW_FD: RawFd = 10;
/// The descriptor the bootstrap reads dev-report lines from (`change <path>`).
const REPORT_FD: RawFd = 11;
const READY_TIMEOUT: Duration = Duration::from_secs(120);
const STEP_TIMEOUT: Duration = Duration::from_secs(60);
/// Larger bodies are printed as a head only.
const PRINT_BODY_LIMIT: usize = 64 * 1024;
const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

struct Args {
    node: PathBuf,
    bootstrap: PathBuf,
    shim: PathBuf,
    entry: Option<PathBuf>,
    scenario: String,
    scratch: PathBuf,
    secret_file: PathBuf,
    vite_root: Option<PathBuf>,
    client: Option<PathBuf>,
    /// The hot module, relative to the project root (default `src/lib/hot.js`).
    hot: Option<String>,
    target: String,
    /// The database socket directory when a real server owns it (`--db-dir`).
    db_dir: Option<PathBuf>,
    /// The bootstrap's accounting mode: `on`, `als` or `off` (`--accounting`).
    accounting: String,
    /// `http-echo`, `http-hello` or `ws-echo` (`bench` scenario).
    bench: Option<String>,
    concurrency: u64,
    sockets: u64,
    /// Requests (http) or messages (ws) per measured run.
    units: u64,
    warmup: u64,
    runs: u64,
    seconds: u64,
    /// The supervisor edits the hot file this many seconds into a `load` run.
    hmr_after: Option<u64>,
}

fn number(
    given: &std::collections::BTreeMap<String, String>,
    name: &str,
    default: u64,
) -> Res<u64> {
    match given.get(name) {
        None => Ok(default),
        Some(value) => value
            .parse()
            .map_err(|_| format!("--{name} needs a number")),
    }
}

fn main() {
    match args().and_then(run) {
        Ok(report) => println!("{report}"),
        Err(message) => {
            eprintln!("spike_driver: {message}");
            std::process::exit(1);
        }
    }
}

fn args() -> Res<Args> {
    let mut raw = std::env::args().skip(1);
    let mut given = std::collections::BTreeMap::new();
    while let Some(key) = raw.next() {
        let Some(name) = key.strip_prefix("--") else {
            return Err(format!("unexpected argument {key}"));
        };
        let Some(value) = raw.next() else {
            return Err(format!("--{name} needs a value"));
        };
        given.insert(name.to_owned(), value);
    }
    let take = |name: &str| given.get(name).cloned().ok_or(format!("missing --{name}"));
    let optional = |name: &str| given.get(name).map(PathBuf::from);
    Ok(Args {
        node: take("node")?.into(),
        bootstrap: take("bootstrap")?.into(),
        shim: take("shim")?.into(),
        entry: optional("entry"),
        scenario: take("scenario")?,
        scratch: take("scratch")?.into(),
        secret_file: take("secret-file")?.into(),
        vite_root: optional("vite-root"),
        client: optional("client"),
        hot: given.get("hot").cloned(),
        db_dir: optional("db-dir"),
        accounting: given
            .get("accounting")
            .cloned()
            .unwrap_or_else(|| "off".to_owned()),
        bench: given.get("bench").cloned(),
        concurrency: number(&given, "concurrency", 1)?,
        sockets: number(&given, "sockets", 1)?,
        units: number(&given, "units", 1000)?,
        warmup: number(&given, "warmup", 0)?,
        runs: number(&given, "runs", 1)?,
        seconds: number(&given, "seconds", 2)?,
        hmr_after: given
            .get("hmr-after")
            .map(|value| value.parse::<u64>())
            .transpose()
            .map_err(|_| "--hmr-after needs a number".to_owned())?,
        target: given
            .get("target")
            .cloned()
            .unwrap_or_else(|| "/".to_owned()),
    })
}

fn run(args: Args) -> Res<Value> {
    // Held by the supervisor only: never put in the environment or a frame.
    let credential = fs::read_to_string(&args.secret_file)
        .map_err(|err| format!("the credential file: {err}"))?;
    // AF_UNIX paths are capped at 108 bytes, and the checkout path alone can
    // exceed that, so the socket is bound by its name inside the scratch dir.
    std::env::set_current_dir(&args.scratch).map_err(|err| format!("enter scratch: {err}"))?;
    // The `0600` socket DATABASE_URL names. Bound here so the view's URL is real.
    // With `--db-dir` a real server owns the socket, so nothing is bound here.
    let _db_socket = if args.db_dir.is_none() {
        Some(bind_db_socket()?)
    } else {
        None
    };
    let db_dir = args.db_dir.as_ref().unwrap_or(&args.scratch);
    let db_url = format!("postgresql://app@localhost/app?host={}", db_dir.display());
    // Any scenario with a Vite root runs Vite in the view, with the report channel.
    let dev = args.vite_root.is_some();
    let (report_sup, report_view) = if dev {
        let (view_end, sup_end) =
            socketpair_stream().map_err(|err| format!("dev-report socketpair: {err}"))?;
        (Some(UnixStream::from(sup_end)), Some(view_end))
    } else {
        (None, None)
    };
    let (pid, mut link) = spawn_view(&args, &db_url, report_view)?;

    if let Err(message) = link.expect_ready(Instant::now() + READY_TIMEOUT) {
        return Err(format!("{message}; {}", child_status(pid)));
    }
    let mut report = match args.scenario.as_str() {
        "http" => scenario_http(&mut link)?,
        "ws" => scenario_ws(&mut link)?,
        "get" => scenario_get(&mut link, &args.target)?,
        "idle" => {
            // The view's kernel CPU over the quiet window (ADR-0018 point 7's K).
            let cpu0 = tree_cpu_ns(pid.as_raw() as u32);
            let start = Instant::now();
            std::thread::sleep(Duration::from_secs(args.seconds));
            json!({
                "scenario": "idle",
                "seconds": args.seconds,
                "wall_ns": u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX),
                "tree_cpu_ns": tree_cpu_ns(pid.as_raw() as u32).saturating_sub(cpu0),
            })
        }
        "dev" => {
            let trigger = report_sup.ok_or("the dev scenario needs the report channel")?;
            scenario_dev(&mut link, &args, trigger)?
        }
        "attribution" => scenario_attribution(&mut link, args.units)?,
        "bench" => scenario_bench(&mut link, pid.as_raw() as u32, &args)?,
        "load" => scenario_load(&mut link, pid.as_raw() as u32, &args, report_sup)?,
        other => return Err(format!("unknown scenario {other}")),
    };
    // Closing the channel makes the view write its final stats line and exit.
    drop(link);
    report["view_exit"] = json!(wait_exit(pid));
    report["credential_bytes_held_by_supervisor"] = json!(credential.trim().len());
    report["database_url_in_view_env"] = json!(db_url);
    Ok(report)
}

/// Binds `.s.PGSQL.5432` in the current directory (the scratch directory) and
/// makes it `0600`.
fn bind_db_socket() -> Res<UnixListener> {
    let name = ".s.PGSQL.5432";
    let _ = fs::remove_file(name);
    let listener = UnixListener::bind(name).map_err(|err| format!("bind db socket: {err}"))?;
    fs::set_permissions(name, Permissions::from_mode(0o600))
        .map_err(|err| format!("chmod db socket: {err}"))?;
    Ok(listener)
}

/// view.chan's supervisor end and the frames read from it.
struct Link {
    sock: UnixStream,
    decoder: Decoder,
    /// Sum of every COST the view sent (ADR-0018 point 7), and its frame count.
    charged_ns: u64,
    cost_frames: u64,
    /// The same charges per flow (stream id).
    charged_by_flow: std::collections::BTreeMap<u32, u64>,
}

/// One inbound frame, with the stream it belongs to.
enum Inbound {
    Std(u32, Frame),
    Spike(u32, Spike),
}

impl Inbound {
    fn name(&self) -> String {
        match self {
            Self::Std(id, frame) => format!("{frame:?} on stream {id}"),
            Self::Spike(id, spike) => {
                let kind = match spike {
                    Spike::Cost { .. } => "COST",
                    Spike::WsConnect { .. } => "WS_CONNECT",
                    Spike::WsAccept { .. } => "WS_ACCEPT",
                    Spike::WsRecv { .. } => "WS_RECV",
                    Spike::WsSend { .. } => "WS_SEND",
                    Spike::WsDisconnect { .. } => "WS_DISCONNECT",
                };
                format!("{kind} on stream {id}")
            }
        }
    }
}

impl Link {
    fn expect_ready(&mut self, deadline: Instant) -> Res<()> {
        match self.next(deadline)? {
            Inbound::Std(0, Frame::Ready) => Ok(()),
            other => Err(format!("expected READY, got {}", other.name())),
        }
    }

    fn send(&mut self, frame: &Frame, id: u32) -> Res<()> {
        let mut out = Vec::new();
        Limits::default()
            .encode(frame, id, &mut out)
            .map_err(|err| err.to_string())?;
        self.write(&out)
    }

    fn send_spike(&mut self, spike: &Spike, id: u32) -> Res<()> {
        let mut out = Vec::new();
        spike_wire::encode(spike, id, &mut out)?;
        self.write(&out)
    }

    fn write(&mut self, bytes: &[u8]) -> Res<()> {
        self.sock
            .write_all(bytes)
            .map_err(|err| format!("view.chan write: {err}"))
    }

    /// The next inbound frame, or `None` once `deadline` passes with nothing
    /// complete. Frames already buffered are returned before any read.
    fn poll(&mut self, deadline: Instant) -> Res<Option<Inbound>> {
        loop {
            match self.decoder.next_raw() {
                Ok(Some((id, raw))) => {
                    if spike_wire::is_spike(raw.ty) {
                        match spike_wire::decode(raw.ty, &raw.payload)? {
                            // COST is accounting, not a message: tally it and read on.
                            Spike::Cost { cpu_ns } => {
                                self.charged_ns += cpu_ns;
                                self.cost_frames += 1;
                                *self.charged_by_flow.entry(id).or_insert(0) += cpu_ns;
                                continue;
                            }
                            spike => return Ok(Some(Inbound::Spike(id, spike))),
                        }
                    }
                    let frame = raw.into_frame().map_err(|err| err.to_string())?;
                    return Ok(Some(Inbound::Std(id, frame)));
                }
                Ok(None) => {}
                Err(err) => return Err(format!("view.chan decode: {err}")),
            }
            let Some(left) = deadline
                .checked_duration_since(Instant::now())
                .filter(|left| !left.is_zero())
            else {
                return Ok(None);
            };
            self.sock
                .set_read_timeout(Some(left))
                .map_err(|err| format!("view.chan timeout: {err}"))?;
            let mut chunk = vec![0_u8; 64 * 1024];
            match self.sock.read(&mut chunk) {
                Ok(0) => return Err("view.chan closed (the view exited)".to_owned()),
                Ok(read) => self.decoder.push(&chunk[..read]),
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(err)
                    if matches!(
                        err.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    return Ok(None);
                }
                Err(err) => return Err(format!("view.chan read: {err}")),
            }
        }
    }

    fn next(&mut self, deadline: Instant) -> Res<Inbound> {
        self.poll(deadline)?
            .ok_or_else(|| "timed out waiting for view.chan".to_owned())
    }
}

fn spawn_view(args: &Args, db_url: &str, report: Option<OwnedFd>) -> Res<(blastit_sys::Pid, Link)> {
    let (view_end, sup_end) = socketpair_stream().map_err(|err| format!("socketpair: {err}"))?;
    let stdout = File::create(args.scratch.join("view.stdout"))
        .map_err(|err| format!("view stdout: {err}"))?;
    let stderr = File::create(args.scratch.join("view.stderr"))
        .map_err(|err| format!("view stderr: {err}"))?;
    // The pinned `node`, opened in the parent and held by descriptor: the child
    // execs it with `execveat(fd, "", AT_EMPTY_PATH)`, never by path.
    let node = File::open(&args.node).map_err(|err| format!("open node: {err}"))?;
    let node_fd =
        fcntl_dupfd_cloexec(node.as_fd(), 100).map_err(|err| format!("dup node: {err}"))?;
    let scratch = args.scratch.display().to_string();
    let mut argv = vec![
        cstr(&args.node.to_string_lossy())?,
        cstr("--disable-proto=delete")?,
        cstr(&args.bootstrap.to_string_lossy())?,
        cstr(&format!("--view-fd={VIEW_FD}"))?,
        cstr(&format!("--shim={}", args.shim.display()))?,
        cstr(&format!("--accounting={}", args.accounting))?,
    ];
    let mut keep = vec![view_end.as_raw_fd(), node_fd.as_raw_fd()];
    if let (Some(root), Some(report_fd)) = (&args.vite_root, &report) {
        argv.push(cstr("--mode=vite")?);
        argv.push(cstr(&format!("--vite-root={}", root.display()))?);
        argv.push(cstr(&format!("--dev-report-fd={REPORT_FD}"))?);
        keep.push(report_fd.as_raw_fd());
    } else {
        let entry = args.entry.as_ref().ok_or("an entry module is needed")?;
        argv.push(cstr("--mode=entry")?);
        argv.push(cstr(&format!("--entry={}", entry.display()))?);
    }
    // The swapped environment: nothing from the supervisor, NODE_* absent.
    // `ORIGIN` is adapter-node's own setting for the public origin (its default
    // is https), and this spike serves plain HTTP on the loopback port.
    let env = [
        cstr("PATH=/usr/bin:/bin")?,
        cstr(&format!("HOME={scratch}"))?,
        cstr(&format!("TMPDIR={scratch}"))?,
        cstr("LANG=C.UTF-8")?,
        cstr("ORIGIN=http://localhost:8080")?,
        cstr(&format!("DATABASE_URL={db_url}"))?,
    ];
    let io = ChildIo {
        stdout: Some(OwnedFd::from(stdout)),
        stderr: Some(OwnedFd::from(stderr)),
        keep,
        limits: Rlimits {
            nproc: None,
            nofile: Some(1024),
            core_zero: true,
        },
        working_dir: Some(args.scratch.clone()),
    };
    match fork().map_err(|err| format!("fork: {err}"))? {
        Fork::Parent(pid) => Ok((
            pid,
            Link {
                sock: UnixStream::from(sup_end),
                decoder: Decoder::new(Limits::default()),
                charged_ns: 0,
                cost_frames: 0,
                charged_by_flow: std::collections::BTreeMap::new(),
            },
        )),
        Fork::Child => child_main(io, view_end, report, &node_fd, &argv, &env),
    }
}

fn cstr(text: &str) -> Res<CString> {
    CString::new(text).map_err(|_| "a NUL byte in argv or the environment".to_owned())
}

/// The child: `ChildPlan` steps 1–7, then `execveat` of `node`. Never returns.
fn child_main(
    io: ChildIo,
    view_end: OwnedFd,
    report: Option<OwnedFd>,
    node_fd: &OwnedFd,
    argv: &[CString],
    env: &[CString],
) -> ! {
    let plan = ChildPlan {
        name: "view node-spike".to_owned(),
        io,
        privileges: Privileges::Shared,
        filter: Filter::Seccomp(SeccompRole::View { egress: false }),
        pgroup: false,
        mask: None,
    };
    if let Err(message) = enter(plan) {
        child_exit(&message, 1);
    }
    // Every passed descriptor is first copied above 100, so that placing it on
    // 10 or 11 cannot overwrite another passed one. The copies close on exec.
    let high_view = match fcntl_dupfd_cloexec(view_end.as_fd(), 100) {
        Ok(fd) => fd,
        Err(err) => child_exit(&format!("view.chan: {err}"), 1),
    };
    drop(view_end);
    let high_report = match report {
        Some(fd) => match fcntl_dupfd_cloexec(fd.as_fd(), 100) {
            Ok(copy) => Some(copy),
            Err(err) => child_exit(&format!("dev-report: {err}"), 1),
        },
        None => None,
    };
    if let Err(err) = dup_onto(high_view.as_fd(), VIEW_FD) {
        child_exit(&format!("view.chan: {err}"), 1);
    }
    if let Some(copy) = &high_report
        && let Err(err) = dup_onto(copy.as_fd(), REPORT_FD)
    {
        child_exit(&format!("dev-report: {err}"), 1);
    }
    let err = exec_by_fd(node_fd.as_raw_fd(), argv, env);
    child_exit(&format!("execveat: {err}"), 127)
}

/// `execveat(fd, "", argv, envp, AT_EMPTY_PATH)`: the program is named by
/// descriptor, so no path is resolved after the pin. Returns only on failure.
fn exec_by_fd(fd: RawFd, argv: &[CString], env: &[CString]) -> io::Error {
    // `execveat` takes `*mut` arrays; the kernel only reads them.
    let mut argv_ptrs: Vec<*mut libc::c_char> =
        argv.iter().map(|arg| arg.as_ptr().cast_mut()).collect();
    argv_ptrs.push(std::ptr::null_mut());
    let mut env_ptrs: Vec<*mut libc::c_char> =
        env.iter().map(|entry| entry.as_ptr().cast_mut()).collect();
    env_ptrs.push(std::ptr::null_mut());
    // SAFETY: `c""` is a NUL-terminated string. `argv_ptrs` and `env_ptrs` are
    // NUL-terminated arrays of pointers into `argv` and `env`, which live across
    // the call. `AT_EMPTY_PATH` makes `fd` the program, so no path is resolved.
    unsafe {
        libc::execveat(
            fd,
            c"".as_ptr(),
            argv_ptrs.as_ptr(),
            env_ptrs.as_ptr(),
            libc::AT_EMPTY_PATH,
        );
    }
    io::Error::last_os_error()
}

fn child_status(pid: blastit_sys::Pid) -> String {
    child_status_within(pid, Duration::from_secs(3))
}

fn child_status_within(pid: blastit_sys::Pid, wait: Duration) -> String {
    let Some(pid) = Pid::from_raw(pid.as_raw()) else {
        return "the view pid is not valid".to_owned();
    };
    let deadline = Instant::now() + wait;
    loop {
        match waitpid(Some(pid), WaitOptions::NOHANG) {
            Ok(Some((_, status))) => {
                return match (status.exit_status(), status.terminating_signal()) {
                    (Some(code), _) => format!("the view exited with status {code}"),
                    (_, Some(signal)) => format!("the view was killed by signal {signal}"),
                    _ => "the view ended".to_owned(),
                };
            }
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(None) => return "the view is still running".to_owned(),
            Err(err) => return format!("waitpid: {err}"),
        }
    }
}

fn req_head(target: &str, method: &str, headers: &[(&str, &str)]) -> ReqHead {
    ReqHead {
        method: method.as_bytes().to_vec(),
        target: target.as_bytes().to_vec(),
        headers: headers
            .iter()
            .map(|(name, value)| (name.as_bytes().to_vec(), value.as_bytes().to_vec()))
            .collect(),
        remote_addr: "127.0.0.1".to_owned(),
        scheme: Scheme::Http,
        server_name: "localhost".to_owned(),
        server_port: 8080,
        peer_addr: "127.0.0.1:50000".to_owned(),
    }
}

/// One request and its response, read to `DONE`.
struct Exchange {
    id: u32,
    method: String,
    target: String,
    status: Option<u16>,
    reason: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    end: String,
    outcome: String,
}

impl Exchange {
    fn to_json(&self) -> Value {
        let body = if self.body.len() <= PRINT_BODY_LIMIT {
            json!(String::from_utf8_lossy(&self.body))
        } else {
            json!(format!(
                "<{} bytes; first 64 shown: {}>",
                self.body.len(),
                String::from_utf8_lossy(&self.body[..64])
            ))
        };
        json!({
            "id": self.id,
            "method": self.method,
            "target": self.target,
            "status": self.status,
            "headers": self.headers,
            "body_len": self.body.len(),
            "body": body,
            "end": self.end,
            "outcome": self.outcome,
        })
    }
}

fn exchange(
    link: &mut Link,
    id: u32,
    method: &str,
    target: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
) -> Res<Exchange> {
    link.send(&Frame::ReqHead(req_head(target, method, headers)), id)?;
    if let Some(body) = body {
        for chunk in body.chunks(256 * 1024) {
            link.send(&Frame::ReqBody(chunk.to_vec()), id)?;
        }
    }
    link.send(&Frame::ReqEnd, id)?;
    let deadline = Instant::now() + STEP_TIMEOUT;
    let mut ex = Exchange {
        id,
        method: method.to_owned(),
        target: target.to_owned(),
        status: None,
        reason: String::new(),
        headers: Vec::new(),
        body: Vec::new(),
        end: String::new(),
        outcome: String::new(),
    };
    loop {
        match link.next(deadline)? {
            Inbound::Std(got, Frame::RespHead(head)) if got == id => {
                ex.status = Some(head.status);
                ex.reason = String::from_utf8_lossy(&head.reason).into_owned();
                ex.headers = head
                    .headers
                    .iter()
                    .map(|(name, value)| {
                        (
                            String::from_utf8_lossy(name).into_owned(),
                            String::from_utf8_lossy(value).into_owned(),
                        )
                    })
                    .collect();
            }
            Inbound::Std(got, Frame::RespBody(chunk)) if got == id => {
                ex.body.extend_from_slice(&chunk);
                if !chunk.is_empty() {
                    // Credit the bytes back, so the view's `drain` fires.
                    let bytes =
                        u32::try_from(chunk.len()).map_err(|_| "a body chunk is too large")?;
                    link.send(&Frame::Window { bytes }, id)?;
                }
            }
            Inbound::Std(got, Frame::RespEnd) if got == id => ex.end = "RESP_END".to_owned(),
            Inbound::Std(got, Frame::RespEndCost { .. }) if got == id => {
                ex.end = "RESP_END_COST".to_owned();
            }
            Inbound::Std(got, Frame::RespAbort { reason }) if got == id => {
                ex.end = format!("RESP_ABORT: {reason}");
            }
            Inbound::Std(got, Frame::Done { outcome }) if got == id => {
                ex.outcome = outcome_name(outcome);
                return Ok(ex);
            }
            other => return Err(format!("request {id}: unexpected {}", other.name())),
        }
    }
}

fn outcome_name(outcome: DoneOutcome) -> String {
    format!("{outcome:?}")
}

fn scenario_http(link: &mut Link) -> Res<Value> {
    let host = [("host", "localhost:8080")];
    // A browser sends `origin` on a POST; SvelteKit's CSRF guard refuses a
    // form-type POST without one, so the spike sends what a browser would.
    // `http` frames the body, so a real request carries its length: `spike-body`.
    let post = [
        ("host", "localhost:8080"),
        ("origin", "http://localhost:8080"),
        ("content-type", "text/plain"),
        ("content-length", "10"),
    ];
    let requests = [
        exchange(link, 1, "GET", "/hello", &host, None)?,
        exchange(link, 2, "POST", "/echo", &post, Some(b"spike-body"))?,
        exchange(link, 3, "GET", "/env", &host, None)?,
        // Twice the initial window: completes only if WINDOW reaches the view.
        exchange(link, 4, "GET", "/big", &host, None)?,
    ];
    Ok(json!({
        "scenario": "http",
        "requests": requests.iter().map(Exchange::to_json).collect::<Vec<_>>(),
    }))
}

fn scenario_get(link: &mut Link, target: &str) -> Res<Value> {
    let host = [("host", "localhost:8080")];
    let ex = exchange(link, 1, "GET", target, &host, None)?;
    Ok(json!({ "scenario": "get", "requests": [ex.to_json()] }))
}

fn next_send(link: &mut Link, deadline: Instant) -> Res<(u8, Vec<u8>)> {
    match link.next(deadline)? {
        Inbound::Spike(2, Spike::WsSend { kind, data }) => Ok((kind, data)),
        other => Err(format!("expected WS_SEND, got {}", other.name())),
    }
}

fn scenario_ws(link: &mut Link) -> Res<Value> {
    let hello = exchange(
        link,
        1,
        "GET",
        "/hello",
        &[("host", "localhost:8080")],
        None,
    )?;
    let upgrade = [
        ("host", "localhost:8080"),
        ("upgrade", "websocket"),
        ("connection", "Upgrade"),
        ("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ=="),
        ("sec-websocket-version", "13"),
    ];
    let deadline = Instant::now() + STEP_TIMEOUT;
    link.send_spike(
        &Spike::WsConnect {
            head: req_head("/ws", "GET", &upgrade),
            subprotocols: Vec::new(),
        },
        2,
    )?;
    let (subprotocol, accept_headers) = match link.next(deadline)? {
        Inbound::Spike(
            2,
            Spike::WsAccept {
                subprotocol,
                headers,
            },
        ) => (subprotocol, headers),
        Inbound::Std(2, Frame::RespHead(refused)) => {
            return Err(format!("the upgrade was refused with {}", refused.status));
        }
        other => return Err(format!("upgrade: unexpected {}", other.name())),
    };
    link.send_spike(
        &Spike::WsRecv {
            kind: KIND_TEXT,
            data: b"hello-spike".to_vec(),
        },
        2,
    )?;
    let text = next_send(link, deadline)?;
    link.send_spike(
        &Spike::WsRecv {
            kind: KIND_BYTES,
            data: vec![0, 1, 2, 255],
        },
        2,
    )?;
    let bytes = next_send(link, deadline)?;
    link.send_spike(&Spike::WsDisconnect { code: 1000 }, 2)?;
    let mut close = None;
    let done = loop {
        match link.next(deadline)? {
            Inbound::Spike(2, Spike::WsSend { kind, data }) => close = Some((kind, data)),
            Inbound::Std(2, Frame::Done { outcome }) => break outcome_name(outcome),
            other => return Err(format!("disconnect: unexpected {}", other.name())),
        }
    };
    let close_json = close.map(|(kind, data)| {
        let code = match data.get(..2) {
            Some(&[high, low]) => u16::from_be_bytes([high, low]),
            _ => 0,
        };
        json!({ "kind": kind, "code": code })
    });
    Ok(json!({
        "scenario": "ws",
        "hello": hello.to_json(),
        "accept": {
            "subprotocol": subprotocol,
            "headers": accept_headers
                .iter()
                .map(|(name, value)| (String::from_utf8_lossy(name).into_owned(), String::from_utf8_lossy(value).into_owned()))
                .collect::<Vec<_>>(),
        },
        "echo_text": { "kind": text.0, "data": String::from_utf8_lossy(&text.1) },
        "echo_bytes": { "kind": bytes.0, "data": bytes.1 },
        "close": close_json,
        "done": done,
    }))
}

// ---- pass 3: measurement ------------------------------------------------------

/// Clock ticks per second, the unit of the CPU fields in `/proc/<pid>/stat`.
fn clock_ticks() -> u64 {
    // SAFETY: `sysconf` takes a constant name and has no effect on memory.
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    u64::try_from(ticks).unwrap_or(100)
}

/// The supervisor's own CPU (user + system) in ns, from `getrusage(RUSAGE_SELF)`.
fn driver_cpu_ns() -> u64 {
    // SAFETY: an all-zero rusage is a valid value, and getrusage only writes to it.
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    // SAFETY: `usage` is a valid, writable rusage for the duration of the call.
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) } != 0 {
        return 0;
    }
    let ns = |time: libc::timeval| {
        u64::try_from(time.tv_sec).unwrap_or(0) * 1_000_000_000
            + u64::try_from(time.tv_usec).unwrap_or(0) * 1_000
    };
    ns(usage.ru_utime) + ns(usage.ru_stime)
}

/// CPU of the view process and its live descendants, in ns, from `/proc`. A
/// process's entry already holds the CPU of all its threads, so threads are not
/// counted twice. This is the kernel's total (ADR-0018 point 7's `K`).
fn tree_cpu_ns(root: u32) -> u64 {
    let Ok(entries) = fs::read_dir("/proc") else {
        return 0;
    };
    // (pid, ppid, utime + stime in ticks)
    let mut rows: Vec<(u32, u32, u64)> = Vec::new();
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(stat) = fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        // The command name is in parentheses and may hold spaces, so the fields
        // start after the last `)`: state, ppid, ..., utime (11), stime (12).
        let Some(close) = stat.rfind(')') else {
            continue;
        };
        let fields: Vec<&str> = stat[close + 1..].split_whitespace().collect();
        let ppid = fields.get(1).and_then(|field| field.parse::<u32>().ok());
        let utime = fields.get(11).and_then(|field| field.parse::<u64>().ok());
        let stime = fields.get(12).and_then(|field| field.parse::<u64>().ok());
        if let (Some(ppid), Some(utime), Some(stime)) = (ppid, utime, stime) {
            rows.push((pid, ppid, utime + stime));
        }
    }
    let mut family = HashSet::from([root]);
    loop {
        let before = family.len();
        for (pid, ppid, _) in &rows {
            if family.contains(ppid) {
                family.insert(*pid);
            }
        }
        if family.len() == before {
            break;
        }
    }
    let ticks: u64 = rows
        .iter()
        .filter(|(pid, _, _)| family.contains(pid))
        .map(|(_, _, ticks)| *ticks)
        .sum();
    ticks * (1_000_000_000 / clock_ticks())
}

/// When a run ends.
#[derive(Clone, Copy)]
enum Stop {
    /// After this many HTTP responses complete.
    Requests(u64),
    /// After this many websocket echoes arrive.
    Messages(u64),
    /// After this much time (a `load` run).
    Seconds(Duration),
}

/// The HTTP request shape the load generator sends.
struct HttpLoad {
    method: String,
    target: String,
    body: Option<Vec<u8>>,
}

/// The one hot-file edit a `load` run makes (ADR-0018 point 6).
struct HmrStep {
    after: Duration,
    hot: PathBuf,
    trigger: UnixStream,
    fired: bool,
}

/// What one measured run saw.
struct RunStats {
    units: u64,
    wall_ns: u64,
    tree_cpu_ns: u64,
    /// The supervisor's own CPU over the same window (getrusage). COST decoding
    /// (`Link::poll`) runs inside the timed loop, so this includes it: it is the cost
    /// of the measurement's own supervisor, next to the view's (`tree_cpu_ns`).
    driver_cpu_ns: u64,
    charged_ns: u64,
    cost_frames: u64,
    bad_status: u64,
}

impl RunStats {
    fn to_json(&self, index: u64) -> Value {
        json!({
            "run": index,
            "units": self.units,
            "wall_ns": self.wall_ns,
            "tree_cpu_ns": self.tree_cpu_ns,
            "tree_cpu_per_unit_us": self.tree_cpu_ns as f64 / self.units.max(1) as f64 / 1e3,
            "driver_cpu_ns": self.driver_cpu_ns,
            "driver_cpu_per_unit_us": self.driver_cpu_ns as f64 / self.units.max(1) as f64 / 1e3,
            "charged_ns": self.charged_ns,
            "cost_frames": self.cost_frames,
            "bad_status": self.bad_status,
        })
    }
}

/// The bookkeeping of one run.
#[derive(Default)]
struct Progress {
    started: u64,
    units: u64,
    bad_status: u64,
    inflight: HashSet<u32>,
    pending: HashSet<u32>,
    last_frame: Option<Instant>,
}

/// One view process driven by the load generator: its channel, the ids it hands
/// out, its open websockets, and an optional hot-file step.
struct Bench<'a> {
    link: &'a mut Link,
    pid: u32,
    next_id: u32,
    sockets: Vec<u32>,
    message: Vec<u8>,
    hmr: Option<HmrStep>,
}

impl<'a> Bench<'a> {
    fn new(link: &'a mut Link, pid: u32, hmr: Option<HmrStep>) -> Self {
        Self {
            link,
            pid,
            next_id: 1,
            sockets: Vec::new(),
            message: vec![b'x'; 128],
            hmr,
        }
    }

    fn fresh_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// Opens `count` websockets to `/ws`, waiting for each WS_ACCEPT.
    fn open_sockets(&mut self, count: u64) -> Res<()> {
        let upgrade = [
            ("host", "localhost:8080"),
            ("upgrade", "websocket"),
            ("connection", "Upgrade"),
            ("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ=="),
            ("sec-websocket-version", "13"),
        ];
        for _ in 0..count {
            let id = self.fresh_id();
            self.link.send_spike(
                &Spike::WsConnect {
                    head: req_head("/ws", "GET", &upgrade),
                    subprotocols: Vec::new(),
                },
                id,
            )?;
            let deadline = Instant::now() + STEP_TIMEOUT;
            loop {
                match self.link.poll(deadline)? {
                    Some(Inbound::Spike(got, Spike::WsAccept { .. })) if got == id => break,
                    Some(Inbound::Std(got, Frame::RespHead(refused))) if got == id => {
                        return Err(format!("the upgrade was refused with {}", refused.status));
                    }
                    Some(_) => {}
                    None => return Err("timed out waiting for WS_ACCEPT".to_owned()),
                }
            }
            self.sockets.push(id);
        }
        Ok(())
    }

    fn start_http(&mut self, load: &HttpLoad, progress: &mut Progress) -> Res<()> {
        let id = self.fresh_id();
        let length = load.body.as_ref().map(|body| body.len().to_string());
        let mut headers = vec![("host", "localhost:8080")];
        if let Some(length) = length.as_deref() {
            headers.push(("content-length", length));
        }
        self.link.send(
            &Frame::ReqHead(req_head(&load.target, &load.method, &headers)),
            id,
        )?;
        if let Some(body) = &load.body {
            self.link.send(&Frame::ReqBody(body.clone()), id)?;
        }
        self.link.send(&Frame::ReqEnd, id)?;
        progress.inflight.insert(id);
        progress.started += 1;
        Ok(())
    }

    fn send_message(&mut self, sock: u32) -> Res<()> {
        let data = self.message.clone();
        self.link.send_spike(
            &Spike::WsRecv {
                kind: KIND_TEXT,
                data,
            },
            sock,
        )
    }

    /// Starts whatever the stop rule still allows: HTTP requests up to the
    /// concurrency, and one message on every idle websocket.
    fn top_up(
        &mut self,
        http: Option<&HttpLoad>,
        concurrency: u64,
        stop: Stop,
        deadline: Option<Instant>,
        progress: &mut Progress,
    ) -> Res<()> {
        if let Some(load) = http {
            while (progress.inflight.len() as u64) < concurrency
                && may_start(progress, stop, deadline, Instant::now())
            {
                self.start_http(load, progress)?;
            }
        }
        for sock in self.sockets.clone() {
            if !progress.pending.contains(&sock)
                && may_start(progress, stop, deadline, Instant::now())
            {
                self.send_message(sock)?;
                progress.pending.insert(sock);
                progress.started += 1;
            }
        }
        Ok(())
    }

    fn on_frame(&mut self, progress: &mut Progress, inbound: Inbound) -> Res<()> {
        progress.last_frame = Some(Instant::now());
        match inbound {
            Inbound::Std(id, Frame::Done { .. }) => {
                if progress.inflight.remove(&id) {
                    progress.units += 1;
                }
            }
            Inbound::Std(id, Frame::RespHead(head)) => {
                if progress.inflight.contains(&id) && head.status != 200 {
                    progress.bad_status += 1;
                }
            }
            Inbound::Std(id, Frame::RespBody(chunk)) => {
                if progress.inflight.contains(&id) && !chunk.is_empty() {
                    let bytes = u32::try_from(chunk.len())
                        .map_err(|_| "a body chunk is too large".to_owned())?;
                    self.link.send(&Frame::Window { bytes }, id)?;
                }
            }
            Inbound::Spike(id, Spike::WsSend { .. }) => {
                if progress.pending.remove(&id) {
                    progress.units += 1;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn maybe_hmr(&mut self, start: Instant) -> Res<()> {
        if let Some(step) = self.hmr.as_mut()
            && !step.fired
            && start.elapsed() >= step.after
        {
            edit_hot(&step.hot, &mut step.trigger, 2)?;
            step.fired = true;
        }
        Ok(())
    }

    /// One measured run: starts what the stop rule allows, pumps the channel
    /// until the rule is met, and drains what is in flight so the next run
    /// starts clean.
    fn run_once(&mut self, http: Option<&HttpLoad>, concurrency: u64, stop: Stop) -> Res<RunStats> {
        let charged0 = self.link.charged_ns;
        let frames0 = self.link.cost_frames;
        let cpu0 = tree_cpu_ns(self.pid);
        let driver0 = driver_cpu_ns();
        let start = Instant::now();
        let deadline = match stop {
            Stop::Seconds(length) => Some(start + length),
            _ => None,
        };
        let mut progress = Progress::default();
        self.top_up(http, concurrency, stop, deadline, &mut progress)?;
        loop {
            let now = Instant::now();
            let finished = match stop {
                Stop::Requests(n) | Stop::Messages(n) => progress.units >= n,
                Stop::Seconds(_) => deadline.is_some_and(|d| now >= d),
            };
            if finished {
                break;
            }
            if progress
                .last_frame
                .is_some_and(|last| last.elapsed() > STEP_TIMEOUT)
            {
                return Err("the load stalled: no frame for 30 s".to_owned());
            }
            self.maybe_hmr(start)?;
            if let Some(inbound) = self.link.poll(now + Duration::from_millis(20))? {
                self.on_frame(&mut progress, inbound)?;
            }
            self.top_up(http, concurrency, stop, deadline, &mut progress)?;
        }
        let drain_until = Instant::now() + STEP_TIMEOUT;
        while !progress.inflight.is_empty() || !progress.pending.is_empty() {
            if Instant::now() > drain_until {
                return Err("the drain did not finish".to_owned());
            }
            if let Some(inbound) = self.link.poll(Instant::now() + Duration::from_millis(20))? {
                self.on_frame(&mut progress, inbound)?;
            }
        }
        Ok(RunStats {
            units: progress.units,
            wall_ns: u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX),
            tree_cpu_ns: tree_cpu_ns(self.pid).saturating_sub(cpu0),
            driver_cpu_ns: driver_cpu_ns().saturating_sub(driver0),
            charged_ns: self.link.charged_ns - charged0,
            cost_frames: self.link.cost_frames - frames0,
            bad_status: progress.bad_status,
        })
    }
}

/// Whether the stop rule still lets one more request or message start.
fn may_start(progress: &Progress, stop: Stop, deadline: Option<Instant>, now: Instant) -> bool {
    match stop {
        Stop::Requests(n) | Stop::Messages(n) => progress.started < n,
        Stop::Seconds(_) => deadline.is_some_and(|d| now < d),
    }
}

/// `bench`: one view, warmed up, then `--runs` measured runs of `--units`
/// requests (http) or messages (ws).
fn scenario_bench(link: &mut Link, pid: u32, args: &Args) -> Res<Value> {
    let kind = args
        .bench
        .clone()
        .ok_or("the bench scenario needs --bench")?;
    let (http, sockets) = match kind.as_str() {
        "http-echo" => (
            Some(HttpLoad {
                method: "POST".to_owned(),
                target: "/echo".to_owned(),
                body: Some(vec![b'a'; 1024]),
            }),
            0,
        ),
        "http-hello" => (
            Some(HttpLoad {
                method: "GET".to_owned(),
                target: "/hello".to_owned(),
                body: None,
            }),
            0,
        ),
        "ws-echo" => (None, args.sockets),
        other => return Err(format!("unknown bench {other}")),
    };
    let stop = |units: u64| {
        if http.is_some() {
            Stop::Requests(units)
        } else {
            Stop::Messages(units)
        }
    };
    let mut bench = Bench::new(link, pid, None);
    bench.open_sockets(sockets)?;
    bench.run_once(http.as_ref(), args.concurrency, stop(args.warmup))?;
    let mut runs = Vec::new();
    for index in 0..args.runs {
        let run = bench.run_once(http.as_ref(), args.concurrency, stop(args.units))?;
        runs.push(run.to_json(index));
    }
    Ok(json!({
        "scenario": "bench",
        "bench": kind,
        "concurrency": args.concurrency,
        "sockets": sockets,
        "units_per_run": args.units,
        "warmup": args.warmup,
        "runs": runs,
    }))
}

/// `load`: for `--seconds`, HTTP requests at `--concurrency` to `--target` and
/// `--sockets` websocket echoes, with an optional hot-file edit at `--hmr-after`.
fn scenario_load(
    link: &mut Link,
    pid: u32,
    args: &Args,
    trigger: Option<UnixStream>,
) -> Res<Value> {
    let root = args
        .vite_root
        .clone()
        .ok_or("the load scenario needs --vite-root")?;
    let hot = root.join(args.hot.as_deref().unwrap_or("src/lib/hot.js"));
    let original = fs::read(&hot).map_err(|err| format!("read the hot file: {err}"))?;
    let hmr = match (trigger, args.hmr_after) {
        (Some(trigger), Some(after)) => Some(HmrStep {
            after: Duration::from_secs(after),
            hot: hot.clone(),
            trigger,
            fired: false,
        }),
        _ => None,
    };
    let http = (args.concurrency > 0).then(|| HttpLoad {
        method: "GET".to_owned(),
        target: args.target.clone(),
        body: None,
    });
    let mut bench = Bench::new(link, pid, hmr);
    let result = load_run(&mut bench, http.as_ref(), args);
    fs::write(&hot, &original).map_err(|err| format!("restore the hot file: {err}"))?;
    let run = result?;
    Ok(json!({
        "scenario": "load",
        "seconds": args.seconds,
        "concurrency": args.concurrency,
        "sockets": args.sockets,
        "target": args.target,
        "hmr_after": args.hmr_after,
        "run": run.to_json(0),
    }))
}

fn load_run(bench: &mut Bench, http: Option<&HttpLoad>, args: &Args) -> Res<RunStats> {
    bench.open_sockets(args.sockets)?;
    bench.run_once(
        http,
        args.concurrency,
        Stop::Seconds(Duration::from_secs(args.seconds)),
    )
}

/// Waits for the view to exit once its channel is closed, and names how it ended.
fn wait_exit(pid: blastit_sys::Pid) -> String {
    child_status_within(pid, Duration::from_secs(20))
}

// ---- pass 4: the two-flow attribution test ----------------------------------

/// `attribution` (ADR-0018 point 7, pass 4): one spinning flow (`/spin`, 50 ms of
/// CPU in its handler) and `--units` quiet echo flows, all requested before any
/// response is read. The handlers' own thread-CPU deltas are the truth; the COST
/// the view charged each flow is the claim.
fn scenario_attribution(link: &mut Link, echoes: u64) -> Res<Value> {
    let host = [("host", "localhost:8080")];
    let mut flows: Vec<(u32, &str)> = vec![(1, "/spin")];
    for index in 0..echoes {
        flows.push((2 + index as u32, "/echo"));
    }
    for (id, target) in &flows {
        link.send(&Frame::ReqHead(req_head(target, "GET", &host)), *id)?;
        link.send(&Frame::ReqEnd, *id)?;
    }
    let mut bodies: std::collections::BTreeMap<u32, Vec<u8>> = std::collections::BTreeMap::new();
    let mut done: HashSet<u32> = HashSet::new();
    let deadline = Instant::now() + STEP_TIMEOUT;
    while done.len() < flows.len() {
        match link.poll(deadline)? {
            Some(Inbound::Std(id, Frame::RespBody(chunk))) => {
                bodies.entry(id).or_default().extend_from_slice(&chunk);
            }
            Some(Inbound::Std(id, Frame::Done { .. })) => {
                done.insert(id);
            }
            Some(_) => {}
            None => return Err("timed out waiting for the attribution flows".to_owned()),
        }
    }
    let rows: Vec<Value> = flows
        .iter()
        .map(|(id, target)| {
            let body = bodies.get(id).cloned().unwrap_or_default();
            let truth: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            json!({
                "id": id,
                "route": target,
                "truth_ns": truth["truth"],
                "charged_ns": link.charged_by_flow.get(id).copied().unwrap_or(0),
            })
        })
        .collect();
    Ok(json!({"scenario": "attribution", "echo_flows": echoes, "flows": rows}))
}

// ---- pass 2: the dev scenario ------------------------------------------------

/// One HTTP/1.1 request from the client, read whole.
struct HttpRequest {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl HttpRequest {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    fn is_upgrade(&self) -> bool {
        self.header("upgrade")
            .is_some_and(|value| value.eq_ignore_ascii_case("websocket"))
    }

    fn header_pairs(&self) -> Vec<(&str, &str)> {
        self.headers
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect()
    }
}

fn read_request(stream: &mut TcpStream) -> Res<HttpRequest> {
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .map_err(|err| format!("client timeout: {err}"))?;
    let mut buf = Vec::new();
    let head_end = loop {
        if let Some(at) = buf.windows(4).position(|window| window == b"\r\n\r\n") {
            break at;
        }
        let mut chunk = [0_u8; 4096];
        let read = stream
            .read(&mut chunk)
            .map_err(|err| format!("client request: {err}"))?;
        if read == 0 {
            return Err("the client closed before its request ended".to_owned());
        }
        buf.extend_from_slice(&chunk[..read]);
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut parts = lines.next().unwrap_or_default().split_whitespace();
    let method = parts.next().ok_or("the request has no method")?.to_owned();
    let target = parts.next().ok_or("the request has no target")?.to_owned();
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_owned()))
        .collect();
    let length = headers
        .iter()
        .find(|(name, _)| name == "content-length")
        .and_then(|(_, value)| value.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = buf[head_end + 4..].to_vec();
    while body.len() < length {
        let mut chunk = [0_u8; 4096];
        let read = stream
            .read(&mut chunk)
            .map_err(|err| format!("client body: {err}"))?;
        if read == 0 {
            return Err("the client closed inside its body".to_owned());
        }
        body.extend_from_slice(&chunk[..read]);
    }
    body.truncate(length);
    Ok(HttpRequest {
        method,
        target,
        headers,
        body,
    })
}

/// Writes the view's response as HTTP/1.1, close-delimited. Hop-by-hop headers
/// are the front's to set, so the view's are dropped.
fn write_http_response(stream: &mut TcpStream, ex: &Exchange) -> Res<()> {
    let status = ex.status.unwrap_or(502);
    let mut head = format!("HTTP/1.1 {status} {}\r\n", ex.reason);
    for (name, value) in &ex.headers {
        let lower = name.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "connection" | "keep-alive" | "transfer-encoding"
        ) {
            continue;
        }
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("connection: close\r\n\r\n");
    let write = |stream: &mut TcpStream| -> io::Result<()> {
        stream.write_all(head.as_bytes())?;
        stream.write_all(&ex.body)?;
        stream.shutdown(Shutdown::Write)
    };
    write(stream).map_err(|err| format!("client write: {err}"))
}

fn scenario_dev(link: &mut Link, args: &Args, trigger: UnixStream) -> Res<Value> {
    let root = args
        .vite_root
        .clone()
        .ok_or("the dev scenario needs --vite-root")?;
    let hot = root.join(args.hot.as_deref().unwrap_or("src/lib/hot.js"));
    // The supervisor really edits the hot file (F3), so the original bytes are
    // put back whatever the outcome.
    let original = fs::read(&hot).map_err(|err| format!("read the hot file: {err}"))?;
    let report = dev_session(link, args, trigger, &root, &hot);
    fs::write(&hot, &original).map_err(|err| format!("restore the hot file: {err}"))?;
    report
}

fn dev_session(
    link: &mut Link,
    args: &Args,
    mut trigger: UnixStream,
    root: &Path,
    hot: &Path,
) -> Res<Value> {
    let client_script = args
        .client
        .clone()
        .ok_or("the dev scenario needs --client")?;
    let hot_url = format!(
        "/{}",
        hot.strip_prefix(root)
            .map_err(|_| "the hot file is outside the project".to_owned())?
            .display()
    );
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|err| format!("listen: {err}"))?;
    listener
        .set_nonblocking(true)
        .map_err(|err| format!("listen: {err}"))?;
    let port = listener
        .local_addr()
        .map_err(|err| format!("listen: {err}"))?
        .port();
    let mut client = Command::new(&args.node)
        .arg(&client_script)
        .arg(port.to_string())
        .arg(&root)
        .arg(&hot_url)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .stdout(File::create(args.scratch.join("client.stdout")).map_err(|err| err.to_string())?)
        .stderr(File::create(args.scratch.join("client.stderr")).map_err(|err| err.to_string())?)
        .spawn()
        .map_err(|err| format!("the client: {err}"))?;

    let mut exchanges = Vec::new();
    let mut ws_report = None;
    let mut next_id: u32 = 1;
    let deadline = Instant::now() + Duration::from_secs(420);
    let status = loop {
        if Instant::now() > deadline {
            let _ = client.kill();
            return Err("the dev session timed out".to_owned());
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                stream
                    .set_nonblocking(false)
                    .map_err(|err| format!("client socket: {err}"))?;
                let request = read_request(&mut stream)?;
                let pairs = request.header_pairs();
                if request.is_upgrade() {
                    let id = next_id;
                    next_id += 1;
                    ws_report = Some(ws_session(
                        link,
                        &mut stream,
                        &request,
                        id,
                        &mut trigger,
                        &hot,
                    )?);
                } else {
                    let id = next_id;
                    next_id += 1;
                    let ex = exchange(
                        link,
                        id,
                        &request.method,
                        &request.target,
                        &pairs,
                        Some(&request.body)
                            .filter(|body| !body.is_empty())
                            .map(Vec::as_slice),
                    )?;
                    write_http_response(&mut stream, &ex)?;
                    exchanges.push(ex.to_json());
                }
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                if let Some(status) = client
                    .try_wait()
                    .map_err(|err| format!("the client: {err}"))?
                {
                    break status;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(err) => return Err(format!("accept: {err}")),
        }
    };
    if !status.success() {
        let stderr = fs::read_to_string(args.scratch.join("client.stderr")).unwrap_or_default();
        return Err(format!("the client exited with {status}: {stderr}"));
    }
    let client_stdout = fs::read_to_string(args.scratch.join("client.stdout"))
        .map_err(|err| format!("client stdout: {err}"))?;
    let client_json: Value = serde_json::from_str(&client_stdout)
        .map_err(|err| format!("the client's report: {err}"))?;
    Ok(json!({
        "scenario": "dev",
        "exchanges": exchanges,
        "ws": ws_report,
        "client": client_json,
    }))
}

/// The supervisor edits the hot file for real, then writes its path on the
/// dev-report descriptor (ADR-0018 point 6: the write comes first, so the
/// bootstrap's `change` sees new content). Svelte files get markup appended and
/// other modules get a comment, so the compiled output really changes.
fn edit_hot(hot: &Path, trigger: &mut UnixStream, edit: u32) -> Res<()> {
    let mut text = fs::read(hot).map_err(|err| format!("read the hot file: {err}"))?;
    let addition = if hot.extension().is_some_and(|ext| ext == "svelte") {
        format!("\n<p data-edit=\"{edit}\">supervisor edit {edit}</p>\n")
    } else {
        format!("\n// supervisor edit {edit}\n")
    };
    text.extend_from_slice(addition.as_bytes());
    fs::write(hot, &text).map_err(|err| format!("write the hot file: {err}"))?;
    trigger
        .write_all(format!("change {}\n", hot.display()).as_bytes())
        .map_err(|err| format!("dev-report write: {err}"))
}

/// The websocket the client opened: WS_CONNECT, the 101 back to the client, and
/// the two-way message loop until the view's `DONE`. A `connected` message from
/// Vite triggers the hot-file change on the dev-report descriptor (point 6).
fn ws_session(
    link: &mut Link,
    client: &mut TcpStream,
    request: &HttpRequest,
    id: u32,
    trigger: &mut UnixStream,
    hot: &Path,
) -> Res<Value> {
    let key = request
        .header("sec-websocket-key")
        .ok_or("the upgrade has no Sec-WebSocket-Key")?
        .to_owned();
    let pairs = request.header_pairs();
    let subprotocols = request
        .header("sec-websocket-protocol")
        .map(|value| {
            value
                .split(',')
                .map(|part| part.trim().to_owned())
                .collect()
        })
        .unwrap_or_default();
    link.send_spike(
        &Spike::WsConnect {
            head: req_head(&request.target, &request.method, &pairs),
            subprotocols,
        },
        id,
    )?;
    let deadline = Instant::now() + STEP_TIMEOUT;
    let (subprotocol, accept_headers) = loop {
        match link.poll(deadline)? {
            Some(Inbound::Spike(
                got,
                Spike::WsAccept {
                    subprotocol,
                    headers,
                },
            )) if got == id => break (subprotocol, headers),
            Some(Inbound::Std(got, Frame::RespHead(refused))) if got == id => {
                return Err(format!("the upgrade was refused with {}", refused.status));
            }
            Some(other) => return Err(format!("upgrade: unexpected {}", other.name())),
            None => return Err("timed out waiting for WS_ACCEPT".to_owned()),
        }
    };
    // RFC 6455 section 4.2.2: the accept key is base64(SHA-1(key + GUID)).
    let digest = Sha1::digest(format!("{key}{WS_GUID}").as_bytes());
    let accept_key = base64::engine::general_purpose::STANDARD.encode(digest.as_slice());
    let mut head = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept_key}\r\n"
    );
    if !subprotocol.is_empty() {
        head.push_str(&format!("Sec-WebSocket-Protocol: {subprotocol}\r\n"));
    }
    for (name, value) in &accept_headers {
        let name = String::from_utf8_lossy(name).into_owned();
        let lower = name.to_ascii_lowercase();
        if matches!(lower.as_str(), "upgrade" | "connection") || lower.starts_with("sec-websocket-")
        {
            continue;
        }
        head.push_str(&format!("{name}: {}\r\n", String::from_utf8_lossy(value)));
    }
    head.push_str("\r\n");
    client
        .write_all(head.as_bytes())
        .map_err(|err| format!("client 101: {err}"))?;

    client
        .set_read_timeout(Some(Duration::from_millis(5)))
        .map_err(|err| format!("client timeout: {err}"))?;
    let session_deadline = Instant::now() + Duration::from_secs(120);
    let mut inbound = Vec::new();
    let mut messages = Vec::new();
    let mut update = None;
    let mut triggered = false;
    let mut disconnect_sent = false;
    let mut close_code = None;
    let done = loop {
        if Instant::now() > session_deadline {
            return Err("the websocket session timed out".to_owned());
        }
        // The view to the client: each WS_SEND is one message or a close.
        match link.poll(Instant::now() + Duration::from_millis(5))? {
            Some(Inbound::Spike(got, Spike::WsSend { kind, data })) if got == id => {
                let opcode = match kind {
                    KIND_TEXT => 1,
                    KIND_BYTES => 2,
                    KIND_CLOSE => 8,
                    other => return Err(format!("WS_SEND kind {other} is not a message")),
                };
                if kind == KIND_TEXT {
                    let text = String::from_utf8_lossy(&data).into_owned();
                    if let Ok(value) = serde_json::from_str::<Value>(&text) {
                        messages.push(value["type"].clone());
                        if value["type"] == "update" {
                            update = Some(value.clone());
                        }
                    }
                    if !triggered && text.contains("\"type\":\"connected\"") {
                        edit_hot(hot, trigger, 1)?;
                        triggered = true;
                    }
                }
                // The client may already be gone; its close is the view's concern.
                let _ = client.write_all(&ws::encode(opcode, &data, None));
            }
            Some(Inbound::Std(got, Frame::Done { outcome })) if got == id => {
                break outcome_name(outcome);
            }
            Some(other) => return Err(format!("websocket: unexpected {}", other.name())),
            None => {}
        }
        // The client to the view: masked frames, unmasked here by `ws::parse`.
        let mut chunk = [0_u8; 16384];
        match client.read(&mut chunk) {
            Ok(0) => {
                // The client's TCP is gone without a close frame: 1001 (going
                // away), since RFC 6455 forbids putting 1006 on the wire.
                if !disconnect_sent {
                    link.send_spike(&Spike::WsDisconnect { code: 1001 }, id)?;
                    disconnect_sent = true;
                }
            }
            Ok(read) => {
                inbound.extend_from_slice(&chunk[..read]);
                while let Some((used, frame)) = ws::parse(&inbound)? {
                    inbound.drain(..used);
                    match frame.opcode {
                        0x1 => link.send_spike(
                            &Spike::WsRecv {
                                kind: KIND_TEXT,
                                data: frame.payload,
                            },
                            id,
                        )?,
                        0x2 => link.send_spike(
                            &Spike::WsRecv {
                                kind: KIND_BYTES,
                                data: frame.payload,
                            },
                            id,
                        )?,
                        0x8 => {
                            let code = match frame.payload.get(..2) {
                                Some(&[high, low]) => u16::from_be_bytes([high, low]),
                                _ => 1005,
                            };
                            close_code = Some(code);
                            if !disconnect_sent {
                                link.send_spike(&Spike::WsDisconnect { code }, id)?;
                                disconnect_sent = true;
                            }
                        }
                        // Pings are answered; pongs are not expected from `ws`.
                        0x9 => {
                            let _ = client.write_all(&ws::encode(0xA, &frame.payload, None));
                        }
                        _ => {}
                    }
                }
            }
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) => {}
            Err(err) => return Err(format!("client read: {err}")),
        }
    };
    Ok(json!({
        "subprotocol": subprotocol,
        "trigger_sent_on_connected": triggered,
        "message_types": messages,
        "update": update,
        "client_close_code": close_code,
        "done": done,
    }))
}
