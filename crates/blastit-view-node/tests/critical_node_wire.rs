//! Critical: the Node view's `view.chan` stream, frame by frame (ADR-0018 points 2,
//! 3 and 8; node2shell items 5 and 8).
//!
//! Real `node` and the real addon answer real `blastit-frame` bytes over a
//! `UnixStream::pair()`. Allowed paths (a body through `WINDOW` credit, the
//! handler the export names) and denied or failing paths (a cancel, a failure
//! before and after the head, an upgrade) are both checked, and a secret inside
//! a thrown error never reaches the wire or stderr.

mod common;

use std::fs;
use std::io::Read;
use std::net::Shutdown;
use std::os::fd::OwnedFd;
use std::os::unix::net::{UnixDatagram, UnixStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use blastit_frame::{Decoder, DoneOutcome, Frame, Limits};
use blastit_sys::child::{Filter, Privileges};
use blastit_sys::{Pid, Rlimits, SeccompRole, current_signal_mask, fork};
use blastit_view::LoadedReport;
use blastit_view::spawn::{ForkProtocol, SpawnContext};
use blastit_view_node::{NodeViewSpawn, fork_node_view};
use common::{Case, Host};

const CASES: &[(&str, Case)] = &[
    (
        "a_request_body_flows_through_window_credit",
        a_request_body_flows_through_window_credit,
    ),
    (
        "cancel_releases_the_stream_and_the_view_survives",
        cancel_releases_the_stream_and_the_view_survives,
    ),
    (
        "a_failure_after_the_head_is_resp_abort_then_done_errored",
        a_failure_after_the_head_is_resp_abort_then_done_errored,
    ),
    (
        "a_failure_before_the_head_is_500_with_no_detail",
        a_failure_before_the_head_is_500_with_no_detail,
    ),
    (
        "an_upgrade_is_403_and_never_reaches_the_app",
        an_upgrade_is_403_and_never_reaches_the_app,
    ),
    (
        "the_handler_export_wins_over_default",
        the_handler_export_wins_over_default,
    ),
    (
        "a_body_method_without_a_length_is_restated_as_chunked",
        a_body_method_without_a_length_is_restated_as_chunked,
    ),
    (
        "a_double_slash_target_cannot_move_the_host_the_app_sees",
        a_double_slash_target_cannot_move_the_host_the_app_sees,
    ),
    (
        "an_absolute_form_target_never_reaches_the_app",
        an_absolute_form_target_never_reaches_the_app,
    ),
    (
        "a_client_cannot_set_the_scheme_the_app_sees",
        a_client_cannot_set_the_scheme_the_app_sees,
    ),
    (
        "a_response_header_with_crlf_is_refused_by_the_real_validation",
        a_response_header_with_crlf_is_refused_by_the_real_validation,
    ),
    (
        "an_idle_view_makes_no_periodic_wakeups",
        an_idle_view_makes_no_periodic_wakeups,
    ),
    (
        "a_notice_reaches_the_view_within_250_ms_in_order",
        a_notice_reaches_the_view_within_250_ms_in_order,
    ),
    (
        "the_view_exits_with_its_channel_while_a_notice_wait_is_armed",
        the_view_exits_with_its_channel_while_a_notice_wait_is_armed,
    ),
    (
        "a_closed_report_end_is_not_reported_and_the_view_does_not_spin",
        a_closed_report_end_is_not_reported_and_the_view_does_not_spin,
    ),
];

const HOST_ECHO: &str = r#"export default {
  fetch(req) {
    const url = new URL(req.url);
    return Response.json({ host: url.host, path: url.pathname });
  },
};
"#;

const SCHEME_ECHO: &str = r#"export default function handler(req, res) {
  res.end(String(req.headers['x-blastit-scheme']));
}
"#;

const CRLF_HEADER: &str = r#"export default function handler(req, res) {
  res.setHeader('x-bad', 'ok\r\nSet-Cookie: injected=1');
  res.end('body');
}
"#;

const BODY_BYTES: usize = 2 * 1024 * 1024;
const FRAME_BYTES: usize = 256 * 1024;
const WINDOW: usize = 1024 * 1024;

const COUNT_BODY: &str = r#"export default async function handler(req, res) {
  let bytes = 0;
  for await (const chunk of req) bytes += chunk.length;
  res.setHeader('content-type', 'text/plain');
  res.end(`got ${bytes}`);
}
"#;

const HANG_OR_OK: &str = r#"export default function handler(req, res) {
  if (req.url === '/hang') return;
  res.end('alive');
}
"#;

const MID_STREAM: &str = r#"export default async function handler(req, res) {
  res.write('partial');
  await new Promise((resolve) => setTimeout(resolve, 20));
  throw new Error('boom');
}
"#;

const SECRET_ERROR: &str = r#"export default async function handler() {
  throw new Error('hunter2-credential in the message');
}
"#;

const UPGRADE_CHECK: &str = r#"export default function handler(req, res) {
  res.end('app ran');
}
"#;

const FRAMING_ECHO: &str = r#"export default function handler(req, res) {
  res.end(`${req.method} ${req.headers['transfer-encoding'] ?? 'none'} ${req.httpVersion}`);
}
"#;

const EXPORTS: &str = r#"export const handler = (req, res) => res.end('handler');
export default (req, res) => res.end('default');
"#;

fn main() {
    match common::host() {
        Ok(host) => common::run(CASES, &host),
        Err(reason) => {
            println!("FAIL host: {reason}");
            std::process::exit(1);
        }
    }
}

/// Boots a view for `entry_source` and returns it past its `READY`.
fn boot(host: &Host, name: &str, entry_source: &str) -> Result<common::Launched, String> {
    let root = common::scratch(name)?;
    let entry = root.join("app/entry.mjs");
    common::write_file(&entry, entry_source)?;
    let runtime = common::prepare(host, &entry)?;
    let mut launched = common::launch(&runtime, &root.join("work"), common::swapped_env())?;
    launched.wire.ready()?;
    Ok(launched)
}

fn a_request_body_flows_through_window_credit(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "window", COUNT_BODY)?;
    let head = common::head(
        "POST",
        "/count",
        &[("content-length", &BODY_BYTES.to_string())],
    );
    launched.wire.send(&head, 1)?;
    // The sender may put `INITIAL_WINDOW` bytes on the wire before any credit.
    let chunk = vec![b'x'; FRAME_BYTES];
    for _ in 0..(WINDOW / FRAME_BYTES) {
        launched.wire.send(&Frame::ReqBody(chunk.clone()), 1)?;
    }
    // The view grants that credit back as the app reads it.
    let mut granted = 0_usize;
    while granted < WINDOW {
        match launched.wire.recv()? {
            (1, Frame::Window { bytes }) => granted += bytes as usize,
            (1, other) => return Err(format!("expected WINDOW, got {other:?}")),
            _ => {}
        }
    }
    for _ in 0..(WINDOW / FRAME_BYTES) {
        launched.wire.send(&Frame::ReqBody(chunk.clone()), 1)?;
    }
    launched.wire.send(&Frame::ReqEnd, 1)?;
    let reply = launched.wire.reply(1)?;
    common::kill_and_reap(launched.pid);
    if reply.status != 200 {
        return Err(format!("status {}", reply.status));
    }
    let text = String::from_utf8_lossy(&reply.body).into_owned();
    if text != format!("got {BODY_BYTES}") {
        return Err(format!("the app read {text:?}, not every byte"));
    }
    if reply.done != Some(DoneOutcome::Completed) {
        return Err(format!("DONE was {:?}", reply.done));
    }
    Ok(())
}

fn cancel_releases_the_stream_and_the_view_survives(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "cancel", HANG_OR_OK)?;
    launched.wire.send(&common::head("GET", "/hang", &[]), 5)?;
    launched.wire.send(&Frame::Cancel, 5)?;
    let cancelled = launched.wire.reply(5)?;
    if cancelled.done != Some(DoneOutcome::Aborted) {
        return Err(format!(
            "a cancelled stream closed with {:?}",
            cancelled.done
        ));
    }
    launched.wire.send(&common::head("GET", "/", &[]), 6)?;
    let after = launched.wire.reply(6)?;
    common::kill_and_reap(launched.pid);
    if after.status != 200 || after.body != b"alive" {
        return Err(format!(
            "the view did not serve after a cancel: {}",
            after.status
        ));
    }
    Ok(())
}

fn a_failure_after_the_head_is_resp_abort_then_done_errored(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "midstream", MID_STREAM)?;
    launched.wire.send(&common::head("GET", "/", &[]), 1)?;
    let reply = launched.wire.reply(1)?;
    common::kill_and_reap(launched.pid);
    if reply.status != 200 || reply.body != b"partial" {
        return Err(format!("status {} body {:?}", reply.status, reply.body));
    }
    if !reply.aborted {
        return Err("a response that broke off after its head sent no RESP_ABORT".to_owned());
    }
    if reply.done != Some(DoneOutcome::Errored) {
        return Err(format!("DONE was {:?}, not errored", reply.done));
    }
    Ok(())
}

fn a_failure_before_the_head_is_500_with_no_detail(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "secret", SECRET_ERROR)?;
    launched.wire.send(&common::head("GET", "/", &[]), 1)?;
    let reply = launched.wire.reply(1)?;
    common::kill_and_reap(launched.pid);
    let stderr = common::stderr_text(launched.stderr);
    if reply.status != 500 || reply.body != b"handler failed" {
        return Err(format!("status {} body {:?}", reply.status, reply.body));
    }
    if String::from_utf8_lossy(&reply.body).contains("hunter2") {
        return Err("the error text reached the client".to_owned());
    }
    if stderr.contains("hunter2") {
        return Err(format!(
            "the error text reached the view's stderr: {stderr}"
        ));
    }
    if !stderr.contains("failed: Error") {
        return Err(format!("the failure names no class: {stderr}"));
    }
    Ok(())
}

fn an_upgrade_is_403_and_never_reaches_the_app(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "upgrade", UPGRADE_CHECK)?;
    let headers = [("upgrade", "websocket"), ("connection", "upgrade")];
    launched
        .wire
        .send(&common::head("GET", "/ws", &headers), 1)?;
    let reply = launched.wire.reply(1)?;
    common::kill_and_reap(launched.pid);
    if reply.status != 403 {
        return Err(format!("an upgrade got {}, not 403", reply.status));
    }
    if reply.body.windows(7).any(|window| window == b"app ran") {
        return Err("an upgrade reached the application".to_owned());
    }
    Ok(())
}

/// F6 at the facade: blastit-http drops a chunked request's `Transfer-Encoding`, so
/// a POST with no length reaches the app restated as chunked, while a GET keeps
/// "no body" and a POST that names its length is left alone.
fn a_body_method_without_a_length_is_restated_as_chunked(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "framing", FRAMING_ECHO)?;
    launched.wire.send(&common::head("POST", "/", &[]), 1)?;
    launched.wire.send(&Frame::ReqEnd, 1)?;
    let post = launched.wire.reply(1)?;
    launched.wire.send(&common::head("GET", "/", &[]), 2)?;
    let get = launched.wire.reply(2)?;
    launched
        .wire
        .send(&common::head("POST", "/", &[("content-length", "3")]), 3)?;
    launched.wire.send(&Frame::ReqBody(b"abc".to_vec()), 3)?;
    launched.wire.send(&Frame::ReqEnd, 3)?;
    let sized = launched.wire.reply(3)?;
    common::kill_and_reap(launched.pid);
    let text = |reply: &common::Reply| String::from_utf8_lossy(&reply.body).into_owned();
    if text(&post) != "POST chunked 1.1" {
        return Err(format!(
            "a POST without a length reached the app as {:?}",
            text(&post)
        ));
    }
    if text(&get) != "GET none 1.1" {
        return Err(format!("a GET gained a framing header: {:?}", text(&get)));
    }
    if text(&sized) != "POST none 1.1" {
        return Err(format!(
            "a POST with a length was re-framed: {:?}",
            text(&sized)
        ));
    }
    Ok(())
}

fn the_handler_export_wins_over_default(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "exports", EXPORTS)?;
    launched.wire.send(&common::head("GET", "/", &[]), 1)?;
    let reply = launched.wire.reply(1)?;
    common::kill_and_reap(launched.pid);
    let stderr = common::stderr_text(launched.stderr);
    if reply.body != b"handler" {
        return Err(format!("served {:?}, not the handler export", reply.body));
    }
    if !stderr.contains("serving the handler export") {
        return Err(format!("the boot line does not name the export: {stderr}"));
    }
    Ok(())
}

/// `//evil.example/x` is origin-form with a doubled slash. The request URL an adapter
/// builds from it must keep the client's Host header, and the path must stay a path.
fn a_double_slash_target_cannot_move_the_host_the_app_sees(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "double-slash", HOST_ECHO)?;
    launched.wire.send(
        &common::head("GET", "//evil.example/x", &[("host", "app.test")]),
        1,
    )?;
    let reply = launched.wire.reply(1)?;
    common::kill_and_reap(launched.pid);
    let text = String::from_utf8_lossy(&reply.body).into_owned();
    if reply.status != 200 || !text.contains("\"host\":\"app.test\"") {
        return Err(format!("the app saw another host: {} {text}", reply.status));
    }
    if !text.contains("\"path\":\"/evil.example/x\"") {
        return Err(format!("the path changed shape: {text}"));
    }
    Ok(())
}

/// An absolute-form target names its own origin. Nothing on this origin may answer
/// it, so the view refuses it with `400` and the application never runs.
fn an_absolute_form_target_never_reaches_the_app(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "absolute-form", HOST_ECHO)?;
    launched.wire.send(
        &common::head("GET", "http://evil.example/x", &[("host", "app.test")]),
        1,
    )?;
    let reply = launched.wire.reply(1)?;
    common::kill_and_reap(launched.pid);
    if reply.status != 400 {
        return Err(format!(
            "an absolute-form target got {}, not 400",
            reply.status
        ));
    }
    if String::from_utf8_lossy(&reply.body).contains("evil.example") {
        return Err("the application saw the absolute-form target".to_owned());
    }
    Ok(())
}

/// A client's own `x-blastit-scheme` is dropped, and the app sees only the scheme the
/// connection was terminated with (`ADR-0018` F5: the origin protocol comes from it).
fn a_client_cannot_set_the_scheme_the_app_sees(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "scheme-spoof", SCHEME_ECHO)?;
    launched.wire.send(
        &common::head(
            "GET",
            "/",
            &[("host", "app.test"), ("x-blastit-scheme", "https")],
        ),
        1,
    )?;
    let reply = launched.wire.reply(1)?;
    common::kill_and_reap(launched.pid);
    let text = String::from_utf8_lossy(&reply.body).into_owned();
    if text != "http" {
        return Err(format!("the app saw the client's scheme: {text:?}"));
    }
    Ok(())
}

/// An app-set header with CR and LF is a second response's worth of bytes on the wire.
/// The view sends it (its facade does not check), and the real response validation in
/// `blastit-http` must refuse it, so the client never sees it.
fn a_response_header_with_crlf_is_refused_by_the_real_validation(
    host: &Host,
) -> Result<(), String> {
    let mut launched = boot(host, "crlf-header", CRLF_HEADER)?;
    launched
        .wire
        .send(&common::head("GET", "/", &[("host", "app.test")]), 1)?;
    let head = loop {
        match launched.wire.recv()? {
            (1, Frame::RespHead(head)) => break head,
            (1, Frame::Cost { .. }) => {}
            (1, other) => {
                common::kill_and_reap(launched.pid);
                return Err(format!("expected RESP_HEAD, got {other:?}"));
            }
            _ => {}
        }
    };
    common::kill_and_reap(launched.pid);
    let injected = head
        .headers
        .iter()
        .any(|(name, value)| name == b"x-bad" && value.contains(&b'\n'));
    if !injected {
        return Err("the view did not send the CRLF header; the case proves nothing".to_owned());
    }
    match blastit_http::validate_response_head(&head) {
        Err(blastit_http::ResponseDefect::HeaderValue) => Ok(()),
        other => Err(format!(
            "a CRLF header was not refused by blastit-http: {other:?}"
        )),
    }
}

// ---- the notice wait (`ADR-0014`): a Vite-mode view with a report end ----------------

const VITE_ENTRY: &str = "export default { fetch: () => new Response('ok') };\n";

/// The stand-in `vite`'s `package.json`: version 6, the one `view.mjs` accepts.
const FAKE_VITE_MANIFEST: &str =
    r#"{"name":"vite","version":"6.0.0","type":"module","module":"index.js"}"#;

/// A stand-in `vite` for the notice cases. `createServer` returns the members
/// `view.mjs` reads, and one `change` listener that appends each file the view
/// invalidates to `changes.log` in the working directory, so a case sees what the
/// view did and in what order.
const FAKE_VITE: &str = r#"import { appendFileSync } from 'node:fs';
import { join } from 'node:path';
const log = join(process.cwd(), 'changes.log');
// The internals `view.mjs` checks by shape before it serves (`verifyViteInternals`).
export class DevEnvironment {
  listen() {}
}
export async function createServer(options) {
  const moduleGraph = { idToModuleMap: new Map(), getModulesByFile: () => [], invalidateModule() {} };
  const client = Object.assign(new DevEnvironment(), {
    moduleGraph,
    pluginContainer: { buildStart: async () => {} },
  });
  return {
    config: { server: { hmr: { server: options.server.hmr.server } } },
    environments: { client },
    middlewares: (req, res, next) => next(),
    transformIndexHtml: async (url, html) => html,
    ssrLoadModule: async () => ({}),
    watcher: { listeners: (name) => (name === 'change' ? [(file) => appendFileSync(log, `${file}\n`)] : []) },
  };
}
"#;

/// A Vite-mode view past its `READY`, with its report end. `sender` is the other end
/// of that report socket: a notice written to it is what the view's wait reads.
struct Reporting {
    pid: Pid,
    chan: UnixStream,
    /// The other end of the report socket; `None` once a case has closed it.
    sender: Option<UnixDatagram>,
    log: PathBuf,
    _stdout: OwnedFd,
    _stderr: OwnedFd,
}

impl Drop for Reporting {
    fn drop(&mut self) {
        common::kill_and_reap(self.pid);
    }
}

impl Reporting {
    /// Writes one supervisor notice to the report end, as the supervisor does.
    fn notify(&self, bytes: &[u8]) -> Result<(), String> {
        let sender = self.sender.as_ref().ok_or("the report end is closed")?;
        sender
            .send(bytes)
            .map(|_| ())
            .map_err(|err| format!("send a notice: {err}"))
    }
}

/// Boots a Vite-mode view whose working directory holds the stand-in `vite`. The
/// report end is non-blocking, as the supervisor makes it, so an empty read is `EAGAIN`.
fn boot_vite(host: &Host, name: &str) -> Result<Reporting, String> {
    let root = common::scratch(name)?;
    let entry = root.join("app/entry.mjs");
    common::write_file(&entry, VITE_ENTRY)?;
    let work = root.join("work");
    // The stand-in Vite is installed in the working directory, not beside the entry (`#578`).
    let runtime = common::prepare_vite_in(host, &entry, &work)?;
    common::write_file(
        &work.join("node_modules/vite/package.json"),
        FAKE_VITE_MANIFEST,
    )?;
    common::write_file(&work.join("node_modules/vite/index.js"), FAKE_VITE)?;
    let (sender, view_end) = UnixDatagram::pair().map_err(|err| err.to_string())?;
    view_end
        .set_nonblocking(true)
        .map_err(|err| err.to_string())?;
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
    let log = work.join("changes.log");
    let forked = fork_node_view(
        NodeViewSpawn {
            ctx,
            runtime: &runtime,
            working_dir: work,
            env: common::swapped_env(),
            protocol: ForkProtocol::NoInterpreter,
            mode: runtime.mode(),
            report: Some(LoadedReport {
                socket: view_end,
                source: 1,
            }),
            before_exec: None,
        },
        &|_: ForkProtocol| fork(),
    )
    .map_err(|err| format!("fork the view: {err}"))?;
    let mut chan = UnixStream::from(forked.scheduler_end);
    chan.set_read_timeout(Some(common::WAIT_LIMIT))
        .map_err(|err| err.to_string())?;
    await_ready(&mut chan)?;
    Ok(Reporting {
        pid: forked.pid,
        chan,
        sender: Some(sender),
        log,
        _stdout: forked.stdout,
        _stderr: forked.stderr,
    })
}

/// Reads frames until the view's `READY`, the barrier after its entry is imported.
fn await_ready(chan: &mut UnixStream) -> Result<(), String> {
    let mut decoder = Decoder::new(Limits::default());
    let mut buf = vec![0_u8; 4096];
    loop {
        if let Some((id, frame)) = decoder.next_frame().map_err(|err| err.to_string())? {
            return match (id, frame) {
                (0, Frame::Ready) => Ok(()),
                (id, frame) => Err(format!("expected READY, got stream {id}: {frame:?}")),
            };
        }
        let read = chan
            .read(&mut buf)
            .map_err(|err| format!("view.chan read: {err}"))?;
        if read == 0 {
            return Err("view.chan closed before READY".to_owned());
        }
        decoder.push(&buf[..read]);
    }
}

/// One supervisor notice: `u8 version 1, u8 'H', u16 count, count * { u16 len, bytes }`.
fn hot_notice(paths: &[&str]) -> Vec<u8> {
    let mut bytes = vec![1, b'H'];
    bytes.extend_from_slice(&u16::try_from(paths.len()).unwrap_or(u16::MAX).to_le_bytes());
    for path in paths {
        bytes.extend_from_slice(&u16::try_from(path.len()).unwrap_or(u16::MAX).to_le_bytes());
        bytes.extend_from_slice(path.as_bytes());
    }
    bytes
}

/// The voluntary context switches of every thread of `pid`, from `/proc/<pid>/task`. A
/// thread that sleeps in the kernel and is woken by an event adds one each time, so a
/// view that wakes on a timer adds one per tick and an idle one adds none.
fn voluntary_switches(pid: Pid) -> Result<u64, String> {
    let tasks = fs::read_dir(format!("/proc/{pid}/task"))
        .map_err(|err| format!("read the threads of {pid}: {err}"))?;
    let mut total = 0_u64;
    for task in tasks {
        let path = task.map_err(|err| err.to_string())?.path().join("status");
        let status =
            fs::read_to_string(&path).map_err(|err| format!("read {}: {err}", path.display()))?;
        let count = status
            .lines()
            .find_map(|line| line.strip_prefix("voluntary_ctxt_switches:"))
            .ok_or_else(|| format!("{} names no switch count", path.display()))?;
        total += count
            .trim()
            .parse::<u64>()
            .map_err(|err| format!("a switch count: {err}"))?;
    }
    Ok(total)
}

/// `USER_HZ`, the unit of `/proc/<pid>/stat`'s CPU fields: 100 on the Linux targets the
/// shim builds for.
const USER_HZ: u64 = 100;

/// The CPU ticks (`utime` + `stime`) the whole view has used, from `/proc/<pid>/stat`.
fn cpu_ticks(pid: Pid) -> Result<u64, String> {
    let path = format!("/proc/{pid}/stat");
    let stat = fs::read_to_string(&path).map_err(|err| format!("read {path}: {err}"))?;
    // The command name sits in parentheses and may hold spaces, so the fields are counted
    // after the last `)`, where the state is field 3 of the file.
    let (_, rest) = stat
        .rsplit_once(')')
        .ok_or_else(|| format!("{path} names no command"))?;
    let field = |number: usize| -> Result<u64, String> {
        rest.split_whitespace()
            .nth(number - 3)
            .ok_or_else(|| format!("{path} has no field {number}"))?
            .parse::<u64>()
            .map_err(|err| format!("a CPU field of {path}: {err}"))
    };
    Ok(field(14)? + field(15)?)
}

/// The view's stderr after the view has been stopped: its pipe closes with it, so the
/// read ends at the view's last line.
fn stderr_after_exit(view: &Reporting) -> String {
    common::kill_and_reap(view.pid);
    match view._stderr.try_clone() {
        Ok(fd) => common::stderr_text(fs::File::from(fd)),
        Err(err) => format!("(unreadable: {err})"),
    }
}

/// Polls `log` until it begins with `want`, which is the view's invalidations in order.
fn wait_for_log(log: &Path, want: &str, within: Duration) -> Result<(), String> {
    let deadline = Instant::now() + within;
    loop {
        let text = fs::read_to_string(log).unwrap_or_default();
        if text.starts_with(want) {
            return Ok(());
        }
        if Instant::now() > deadline {
            return Err(format!("the view invalidated {text:?}, not {want:?}"));
        }
        std::thread::sleep(Duration::from_micros(200));
    }
}

/// With no notice, a Vite view makes no periodic call to read its report end: the
/// wait sleeps in the kernel until the end has input. Counted from outside, a view that
/// wakes on a timer adds one switch per tick (a `25 ms` timer added about 80 in two
/// seconds), so the bound for two seconds is 8.
fn an_idle_view_makes_no_periodic_wakeups(host: &Host) -> Result<(), String> {
    let view = boot_vite(host, "idle")?;
    std::thread::sleep(Duration::from_millis(300));
    let before = voluntary_switches(view.pid)?;
    std::thread::sleep(Duration::from_secs(2));
    let after = voluntary_switches(view.pid)?;
    let wakeups = after.saturating_sub(before);
    if wakeups > 8 {
        return Err(format!(
            "an idle view woke {wakeups} times in 2 s with no notice"
        ));
    }
    Ok(())
}

/// A notice written to the report end reaches the view's invalidation promptly, and two
/// notices are applied in the order they were sent, even when they are queued together
/// and one wake reads both. The design target is 50 ms; the bound is 250 ms, so a loaded
/// CI host does not fail a wake that is correct.
fn a_notice_reaches_the_view_within_250_ms_in_order(host: &Host) -> Result<(), String> {
    let view = boot_vite(host, "notice")?;
    let sent = Instant::now();
    view.notify(&hot_notice(&["one.mjs"]))?;
    view.notify(&hot_notice(&["two.mjs", "three.mjs"]))?;
    if let Err(reason) = wait_for_log(
        &view.log,
        "one.mjs\ntwo.mjs\nthree.mjs\n",
        Duration::from_secs(2),
    ) {
        return Err(format!(
            "{reason}; the view's stderr: {}",
            stderr_after_exit(&view)
        ));
    }
    let elapsed = sent.elapsed();
    if elapsed > Duration::from_millis(250) {
        return Err(format!("the notices took {elapsed:?} to reach the view"));
    }
    Ok(())
}

/// A peer close of the report end is not reported: a datagram socket with nothing queued
/// gives the wait neither input nor a hang-up, so the wait sleeps on in the kernel. The
/// view must not spin on it (its CPU stays flat over 500 ms), and it still exits `0`
/// when its channel ends.
fn a_closed_report_end_is_not_reported_and_the_view_does_not_spin(
    host: &Host,
) -> Result<(), String> {
    let mut view = boot_vite(host, "closed-end")?;
    view.sender = None;
    std::thread::sleep(Duration::from_millis(300));
    let before = cpu_ticks(view.pid)?;
    std::thread::sleep(Duration::from_millis(500));
    let after = cpu_ticks(view.pid)?;
    let spent_ms = after.saturating_sub(before) * 1000 / USER_HZ;
    if spent_ms >= 50 {
        return Err(format!(
            "the view used {spent_ms} ms of CPU in 500 ms with its report end closed"
        ));
    }
    view.chan
        .shutdown(Shutdown::Both)
        .map_err(|err| format!("shut the channel down: {err}"))?;
    let status = common::wait_exit(view.pid, Duration::from_secs(5))?;
    if status.code() != Some(0) {
        return Err(format!("expected exit 0 on channel end, got {status}"));
    }
    Ok(())
}

/// The wait holds nothing open: with a notice wait armed, the view still exits `0` as
/// soon as its channel ends, so a shutdown never waits on the report end.
fn the_view_exits_with_its_channel_while_a_notice_wait_is_armed(host: &Host) -> Result<(), String> {
    let view = boot_vite(host, "exit")?;
    view.chan
        .shutdown(Shutdown::Both)
        .map_err(|err| format!("shut the channel down: {err}"))?;
    let status = common::wait_exit(view.pid, Duration::from_secs(5))?;
    if status.code() != Some(0) {
        return Err(format!("expected exit 0 on channel end, got {status}"));
    }
    Ok(())
}
