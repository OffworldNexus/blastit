//! Critical: the Node view's websocket facade, frame by frame (ADR-0018 point 8).
//!
//! Real `node`, the real shim and the real bootstrap answer real `blastit-frame`
//! websocket frames over a `UnixStream::pair()`. `ws` and `@hono/node-ws` run
//! unchanged: they are installed from the locked fixture in `tests/fixtures/node-ws`
//! by `npm ci`, the way the e2e suites install theirs. Each case is an allowed path
//! (an accept, a message, a clean close) or a denied one (a refusal, a frame the
//! facade refuses, an out-of-order frame, a replaced module), and the view answers
//! the decisions ws.rs and upgrade.mjs document.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use blastit_frame::{DoneOutcome, Frame, Limits, ReqHead, Scheme, WsMessage, WsOutput};
use blastit_testkit::child;
use blastit_view_node::{NodeError, NodeMode};
use common::{Case, Host, Launched, Reply};

const CASES: &[(&str, Case)] = &[
    (
        "ws_echoes_text_and_binary_then_closes_cleanly",
        ws_echoes_text_and_binary_then_closes_cleanly,
    ),
    (
        "hono_node_ws_echoes_text_and_binary",
        hono_node_ws_echoes_text_and_binary,
    ),
    (
        "a_websocket_view_acknowledges_only_what_ws_has_taken",
        a_websocket_view_acknowledges_only_what_ws_has_taken,
    ),
    (
        "no_upgrade_export_refuses_the_connect_with_403",
        no_upgrade_export_refuses_the_connect_with_403,
    ),
    (
        "a_handler_that_throws_before_accept_is_a_500_refusal",
        a_handler_that_throws_before_accept_is_a_500_refusal,
    ),
    (
        "an_explicit_refusal_written_to_the_socket_is_the_refusal",
        an_explicit_refusal_written_to_the_socket_is_the_refusal,
    ),
    (
        "a_refusal_body_over_the_window_is_cut_off_and_the_view_keeps_serving",
        a_refusal_body_over_the_window_is_cut_off_and_the_view_keeps_serving,
    ),
    (
        "a_refusal_body_exactly_at_the_window_is_delivered_whole",
        a_refusal_body_exactly_at_the_window_is_delivered_whole,
    ),
    (
        "a_refusal_body_in_the_rest_of_the_head_is_cut_at_the_window",
        a_refusal_body_in_the_rest_of_the_head_is_cut_at_the_window,
    ),
    (
        "a_refusal_body_one_byte_past_the_window_delivers_exactly_the_window",
        a_refusal_body_one_byte_past_the_window_delivers_exactly_the_window,
    ),
    (
        "a_refusal_body_straddling_the_window_delivers_the_bytes_that_fit",
        a_refusal_body_straddling_the_window_delivers_the_bytes_that_fit,
    ),
    (
        "a_window_grant_mid_refusal_lets_a_body_past_the_window_through_whole",
        a_window_grant_mid_refusal_lets_a_body_past_the_window_through_whole,
    ),
    (
        "a_refusal_cut_after_a_grant_names_the_credit_granted_in_total",
        a_refusal_cut_after_a_grant_names_the_credit_granted_in_total,
    ),
    (
        "a_101_is_accepted_with_its_subprotocol_and_no_handshake_header",
        a_101_is_accepted_with_its_subprotocol_and_no_handshake_header,
    ),
    (
        "an_app_ping_is_sent_as_a_ws_send_ping_and_the_view_survives",
        an_app_ping_is_sent_as_a_ws_send_ping_and_the_view_survives,
    ),
    (
        "an_app_pong_is_dropped_and_the_next_message_is_sent",
        an_app_pong_is_dropped_and_the_next_message_is_sent,
    ),
    (
        "an_oversize_hand_written_ping_is_refused_1002",
        an_oversize_hand_written_ping_is_refused_1002,
    ),
    (
        "a_fin_clear_hand_written_ping_is_refused_1002",
        a_fin_clear_hand_written_ping_is_refused_1002,
    ),
    (
        "a_terminate_after_accept_closes_1001",
        a_terminate_after_accept_closes_1001,
    ),
    (
        "empty_pings_spend_a_byte_each_and_a_message_waits_for_its_window",
        empty_pings_spend_a_byte_each_and_a_message_waits_for_its_window,
    ),
    (
        "a_fragmented_message_is_refused_with_1003",
        a_fragmented_message_is_refused_with_1003,
    ),
    (
        "a_continuation_frame_is_refused_with_1003",
        a_continuation_frame_is_refused_with_1003,
    ),
    (
        "an_outbound_frame_over_the_frame_limit_is_a_fault",
        an_outbound_frame_over_the_frame_limit_is_a_fault,
    ),
    (
        "a_ws_recv_before_accept_is_a_fault_that_exits_cleanly",
        a_ws_recv_before_accept_is_a_fault_that_exits_cleanly,
    ),
    (
        "a_disconnect_for_a_stream_that_never_connected_is_a_fault",
        a_disconnect_for_a_stream_that_never_connected_is_a_fault,
    ),
    (
        "a_disconnect_with_a_code_the_wire_does_not_carry_is_a_decode_fault",
        a_disconnect_with_a_code_the_wire_does_not_carry_is_a_decode_fault,
    ),
    (
        "the_upgrade_module_is_pinned_like_the_bootstrap",
        the_upgrade_module_is_pinned_like_the_bootstrap,
    ),
    (
        "vite_hmr_upgrade_is_answered_by_vites_own_socket_server",
        vite_hmr_upgrade_is_answered_by_vites_own_socket_server,
    ),
    (
        "a_disconnect_before_accept_aborts_with_done_and_the_view_keeps_serving",
        a_disconnect_before_accept_aborts_with_done_and_the_view_keeps_serving,
    ),
    (
        "a_cancel_while_connecting_aborts_and_names_the_timeout",
        a_cancel_while_connecting_aborts_and_names_the_timeout,
    ),
    (
        "a_cancel_while_the_handler_never_accepts_aborts_with_done",
        a_cancel_while_the_handler_never_accepts_aborts_with_done,
    ),
    (
        "a_cancel_after_accept_aborts_with_done",
        a_cancel_after_accept_aborts_with_done,
    ),
    (
        "a_window_lets_the_next_message_out",
        a_window_lets_the_next_message_out,
    ),
    (
        "a_websocket_message_after_done_is_a_fault",
        a_websocket_message_after_done_is_a_fault,
    ),
    (
        "a_failure_after_accept_closes_1011_with_the_failure_as_its_reason",
        a_failure_after_accept_closes_1011_with_the_failure_as_its_reason,
    ),
    (
        "a_bad_handshake_written_to_the_socket_ends_the_view_in_plain_words",
        a_bad_handshake_written_to_the_socket_ends_the_view_in_plain_words,
    ),
    (
        "serve_mode_never_loads_vite_even_when_vite_is_installed",
        serve_mode_never_loads_vite_even_when_vite_is_installed,
    ),
];

const BIG: usize = 600 * 1024;
/// The download credit a refusal body gets: the initial window, never topped up.
const WINDOW: usize = 1024 * 1024;

const PLAIN: &str = "export default function handler(req, res) {\n  res.end('alive');\n}\n";

/// The `ws` echo: text and bytes come back as the kind they arrived as, and the
/// close event's code is logged so a case can read what `ws` was handed.
const WS_ECHO: &str = r#"import { WebSocketServer } from 'ws';
const wss = new WebSocketServer({ noServer: true });
wss.on('connection', (socket) => {
  socket.on('message', (data, isBinary) => socket.send(data, { binary: isBinary }));
  socket.on('close', (code) => process.stderr.write(`closed ${code}\n`));
});
export function upgrade(req, socket, head) {
  wss.handleUpgrade(req, socket, head, (ws) => wss.emit('connection', ws, req));
}
export default function handler(req, res) {
  res.end('alive');
}
"#;

/// A `ws` server whose socket reads only when the app says so. `/count` answers how
/// many messages `ws` has taken, `/resume` lets `ws` read, and `/close` ends the
/// socket from the app's side.
const WS_ACK: &str = r#"import { WebSocketServer } from 'ws';
const wss = new WebSocketServer({ noServer: true });
let held = null;
let taken = 0;
wss.on('connection', (socket) => {
  held = socket;
  socket._socket.pause();
  socket.on('message', () => {
    taken += 1;
  });
});
export function upgrade(req, socket, head) {
  wss.handleUpgrade(req, socket, head, (ws) => wss.emit('connection', ws, req));
}
export default function handler(req, res) {
  if (req.url === '/resume') held._socket.resume();
  if (req.url === '/close') held.close(1000);
  res.end(req.url === '/count' ? String(taken) : 'ok');
}
"#;

/// `@hono/node-ws` over Hono: the same echo, through Hono's upgrade route.
const HONO_ECHO: &str = r#"import { Hono } from 'hono';
import { createNodeWebSocket } from '@hono/node-ws';
import { EventEmitter } from 'node:events';
const app = new Hono();
const { injectWebSocket, upgradeWebSocket } = createNodeWebSocket({ app });
app.get('/echo', upgradeWebSocket(() => ({
  onMessage(event, ws) {
    ws.send(event.data);
  },
  onClose(event) {
    process.stderr.write(`closed ${event.code}\n`);
  },
})));
const server = new EventEmitter();
injectWebSocket(server);
export function upgrade(req, socket, head) {
  server.emit('upgrade', req, socket, head);
}
export default { fetch: (request) => app.fetch(request) };
"#;

const THROWS: &str = r#"export function upgrade() {
  throw new Error('hunter2-credential in the message');
}
export default function handler(req, res) {
  res.end('alive');
}
"#;

/// A `101`, then the socket destroyed with no error: what `ws.terminate()` does.
const RAW_TERMINATE: &str = r#"export function upgrade(req, socket) {
  socket.write('HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n');
  socket.destroy();
}
export default function handler(req, res) {
  res.end('alive');
}
"#;

const EXPLICIT_401: &str = r#"export function upgrade(req, socket) {
  socket.end('HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic\r\nContent-Length: 2\r\n\r\nno');
}
export default function handler(req, res) {
  res.end('alive');
}
"#;

const RAW_101: &str = r#"export function upgrade(req, socket) {
  socket.write('HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: x\r\nSec-WebSocket-Protocol: chat\r\nX-App: 1\r\n\r\n');
}
export default function handler(req, res) {
  res.end('alive');
}
"#;

/// A `101` followed by one frame the view must refuse or drop, written as a single
/// unmasked server frame. `FRAME` is the frame's bytes in JavaScript.
fn raw_frame(frame: &str) -> String {
    format!(
        "export function upgrade(req, socket) {{\n  socket.write('HTTP/1.1 101 Switching Protocols\\r\\nUpgrade: websocket\\r\\nConnection: Upgrade\\r\\n\\r\\n');\n  socket.write(Buffer.from({frame}));\n}}\nexport default function handler(req, res) {{\n  res.end('alive');\n}}\n"
    )
}

/// The app's refused frames, one case each.
const PING: &str = "[0x89, 0x00]";
const PONG_THEN_TEXT: &str = "[0x8a, 0x00, 0x81, 0x01, 0x78]";
const FRAGMENT: &str = "[0x01, 0x01, 0x78]";
const CONTINUATION: &str = "[0x80, 0x01, 0x78]";
/// A header declaring 2 MiB of payload, which the frame limit refuses before any of it arrives.
const OVERSIZE: &str = "[0x82, 127, 0, 0, 0, 0, 0, 0x20, 0, 0]";

const SILENT: &str = "export function upgrade() {}\nexport default function handler(req, res) {\n  res.end('alive');\n}\n";

fn main() {
    match common::host() {
        Ok(host) => common::run(CASES, &host),
        Err(reason) => {
            println!("FAIL host: {reason}");
            std::process::exit(1);
        }
    }
}

/// Boots `source` as the entry of a fresh project.
fn boot(host: &Host, name: &str, source: &str) -> Result<Launched, String> {
    let root = common::scratch(name)?;
    let entry = root.join("app/entry.mjs");
    common::write_file(&entry, source)?;
    boot_entry(host, &root, &entry)
}

/// Boots the module at `entry`, with its imports resolved from where it lives.
fn boot_entry(host: &Host, root: &Path, entry: &Path) -> Result<Launched, String> {
    let runtime = common::prepare(host, &root.join("boot"), entry)?;
    let mut launched = common::launch(&runtime, &root.join("work"), common::swapped_env())?;
    launched.wire.ready()?;
    Ok(launched)
}

/// The directory `ws` and `@hono/node-ws` are installed in.
fn libs_dir() -> Result<PathBuf, String> {
    install_fixture("node-ws", "node_modules/@hono/node-ws/package.json")
}

/// The locked fixture `name`, installed by `npm ci` into the run's scratch space,
/// once per run. `marker` is a file the install is complete when it exists.
fn install_fixture(name: &str, marker: &str) -> Result<PathBuf, String> {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-install"));
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    if !dir.join(marker).is_file() {
        #[expect(
            clippy::disallowed_methods,
            reason = "a partial install under a fixed name is replaced before it is rebuilt: a cache keyed by name, not a per-run scratch tree"
        )]
        let _ = fs::remove_dir_all(&dir);
        blastit_testkit::fs::create_dirs(&dir)
            .map_err(|err| format!("create {}: {err}", dir.display()))?;
        for name in ["package.json", "package-lock.json"] {
            fs::copy(fixture.join(name), dir.join(name))
                .map_err(|err| format!("copy {name}: {err}"))?;
        }
        let status = Command::new("npm")
            .args(["ci", "--no-audit", "--no-fund"])
            .current_dir(&dir)
            .status()
            .map_err(|err| format!("run npm: {err}"))?;
        if !status.success() {
            return Err(format!("npm ci failed in {}", dir.display()));
        }
    }
    Ok(dir)
}

/// Vite's HMR socket is `vite-hmr` on the `hmr.server` emitter the upgrade facade
/// feeds (ADR-0018 point 6): a `vite-hmr` upgrade is accepted by Vite's own
/// WebSocketServer, with the subprotocol the client asked for, and nothing binds a
/// port. A real Vite 6 runs in the view's middleware mode.
fn vite_hmr_upgrade_is_answered_by_vites_own_socket_server(host: &Host) -> Result<(), String> {
    let project = install_fixture("node-vite", "node_modules/vite/package.json")?;
    let root = common::scratch("vite-hmr")?;
    let entry = project.join("app-entry.mjs");
    common::write_file(&entry, PLAIN)?;
    let runtime = common::prepare_in(host, &root.join("boot"), &entry, NodeMode::Vite)?;
    let mut launched = common::launch(&runtime, &project, common::swapped_env())?;
    launched.wire.ready()?;
    // The client asks for `vite-hmr` in its own header as well as in the offer: Vite's
    // listener takes the upgrade by that header. Its own host check admits the
    // loopback names a `blastit dev` browser sends, and no other.
    let mut hmr = connect("/", &["vite-hmr"]);
    if let Frame::WsConnect { head, .. } = &mut hmr {
        head.headers.retain(|(name, _)| name != b"host");
        head.headers.push((b"host".to_vec(), b"localhost".to_vec()));
        head.headers
            .push((b"sec-websocket-protocol".to_vec(), b"vite-hmr".to_vec()));
    }
    let accepted = launched
        .wire
        .send(&hmr, 1)
        .and_then(|()| expect_accept(&mut launched, 1, "vite-hmr"));
    // Vite's client greets over the new socket first: its `connected` message.
    let greeted = accepted.and_then(|_| expect_send(&mut launched, 1).map(|_| ()));
    let outcome = greeted.and_then(|()| {
        launched
            .wire
            .send(&Frame::WsDisconnect { code: 1000 }, 1)
            .and_then(|()| expect_done(&mut launched, 1))
    });
    let stderr = stop_once_logged(&mut launched, "vite dev server in the view");
    let outcome = outcome.map_err(|err| format!("{err}; the view said: {stderr}"))?;
    if outcome != DoneOutcome::Completed {
        return Err("DONE after the HMR disconnect was not completed".to_owned());
    }
    if !stderr.contains("vite dev server in the view") {
        return Err(format!("the view did not start Vite in the view: {stderr}"));
    }
    Ok(())
}

/// Boots `source` as `file` in the libraries' directory, so its imports resolve.
fn boot_libs(host: &Host, name: &str, file: &str, source: &str) -> Result<Launched, String> {
    let entry = libs_dir()?.join(file);
    common::write_file(&entry, source)?;
    boot_entry(host, &common::scratch(name)?, &entry)
}

/// A `WS_CONNECT` for `target`, offering `subprotocols`.
fn connect(target: &str, subprotocols: &[&str]) -> Frame {
    Frame::WsConnect {
        head: ReqHead {
            method: b"GET".to_vec(),
            target: target.as_bytes().to_vec(),
            headers: vec![
                (b"host".to_vec(), b"app.test".to_vec()),
                (b"upgrade".to_vec(), b"websocket".to_vec()),
                (b"connection".to_vec(), b"Upgrade".to_vec()),
                (b"sec-websocket-version".to_vec(), b"13".to_vec()),
                (
                    b"sec-websocket-key".to_vec(),
                    b"dGhlIHNhbXBsZSBub25jZQ==".to_vec(),
                ),
            ],
            remote_addr: "203.0.113.7".to_owned(),
            scheme: Scheme::Http,
            server_name: "app.test".to_owned(),
            server_port: 80,
            peer_addr: "127.0.0.1:50000".to_owned(),
        },
        subprotocols: subprotocols.iter().map(|name| (*name).to_owned()).collect(),
    }
}

/// The next frame of stream `id`, skipping every other stream's. A read that fails
/// names the view's own stderr, which is the reason the view went quiet.
fn next(launched: &mut Launched, id: u32) -> Result<Frame, String> {
    loop {
        let (got, frame) = match launched.wire.recv() {
            Ok(next) => next,
            Err(err) => return Err(format!("{err}; the view said: {}", diagnose(launched))),
        };
        // A COST is the CPU charge the view sends before a frame (ADR-0018 point 7), not a
        // frame of the case: the next real frame is the one a case reads.
        if got == id && !matches!(frame, Frame::Cost { .. }) {
            return Ok(frame);
        }
    }
}

/// The view's stderr, once the view is gone: it is stopped first if it still runs.
fn diagnose(launched: &Launched) -> String {
    if common::wait_exit(launched.pid, Duration::from_secs(5)).is_err() {
        common::kill_and_reap(launched.pid);
    }
    drain(launched)
}

/// A header list as `blastit-frame` carries it: name and value bytes.
type Headers = Vec<(Vec<u8>, Vec<u8>)>;

/// `WS_ACCEPT` with `subprotocol`; its headers are returned as the view sent them.
fn expect_accept(launched: &mut Launched, id: u32, subprotocol: &str) -> Result<Headers, String> {
    match next(launched, id)? {
        Frame::WsAccept {
            subprotocol: got,
            headers,
        } if got == subprotocol => Ok(headers),
        other => Err(format!(
            "expected WS_ACCEPT with {subprotocol:?}, got {other:?}"
        )),
    }
}

/// The next `WS_SEND` of stream `id`. Nothing else may come first, so a `WINDOW`
/// that acknowledges a `WS_RECV` is read by [`expect_output_acked`] instead.
fn expect_send(launched: &mut Launched, id: u32) -> Result<WsOutput, String> {
    match next(launched, id)? {
        Frame::WsSend(output) => Ok(output),
        other => Err(format!("expected WS_SEND, got {other:?}")),
    }
}

/// The next `WS_SEND` of stream `id`, which must be `want`.
fn expect_output(launched: &mut Launched, id: u32, want: WsOutput) -> Result<(), String> {
    let got = expect_send(launched, id)?;
    if got == want {
        Ok(())
    } else {
        Err(format!("expected {want:?}, got {got:?}"))
    }
}

/// The `WS_SEND` `want`, and the `WINDOW` that acknowledges the `WS_RECV` of `credit`
/// bytes that caused it, read in either order: the view acknowledges a message once
/// `ws` has it, and the reply it causes can reach the wire before or after that.
fn expect_output_acked(
    launched: &mut Launched,
    id: u32,
    want: WsOutput,
    credit: u32,
) -> Result<(), String> {
    let (mut sent, mut acked) = (false, false);
    while !(sent && acked) {
        match next(launched, id)? {
            Frame::WsSend(got) if !sent && got == want => sent = true,
            Frame::Window { bytes } if !acked && bytes == credit => acked = true,
            other => {
                return Err(format!(
                    "expected {want:?} and a WINDOW of {credit}, got {other:?}"
                ));
            }
        }
    }
    Ok(())
}

/// The `DONE` that closes stream `id`, and nothing before it.
fn expect_done(launched: &mut Launched, id: u32) -> Result<DoneOutcome, String> {
    match next(launched, id)? {
        Frame::Done { outcome } => Ok(outcome),
        other => Err(format!("expected DONE, got {other:?}")),
    }
}

/// The view's `WS_SEND` close: a refused frame, and its close code.
fn expect_close(launched: &mut Launched, id: u32, code: u16) -> Result<(), String> {
    match expect_send(launched, id)? {
        WsOutput::Close { code: got, .. } if got == code => Ok(()),
        other => Err(format!("expected a {code} close, got {other:?}")),
    }
}

/// Refuses a stream that reached `status` before accept, and checks the refusal
/// ends with `DONE` completed.
fn expect_refusal(launched: &mut Launched, id: u32, status: u16) -> Result<Vec<u8>, String> {
    let reply = launched.wire.reply(id)?;
    if reply.status != status {
        return Err(format!("refused with {}, not {status}", reply.status));
    }
    if reply.done != Some(DoneOutcome::Completed) {
        return Err(format!("the refusal's DONE was {:?}", reply.done));
    }
    Ok(reply.body)
}

fn ws_echoes_text_and_binary_then_closes_cleanly(host: &Host) -> Result<(), String> {
    let mut launched = boot_libs(host, "ws-echo", "ws-echo.mjs", WS_ECHO)?;
    launched.wire.send(&connect("/echo", &[]), 1)?;
    expect_accept(&mut launched, 1, "")?;
    // Each message is acknowledged with a WINDOW of its credit, its length in bytes.
    launched
        .wire
        .send(&Frame::WsRecv(WsMessage::Text("hello".to_owned())), 1)?;
    expect_output_acked(
        &mut launched,
        1,
        WsOutput::Message(WsMessage::Text("hello".to_owned())),
        5,
    )?;
    launched
        .wire
        .send(&Frame::WsRecv(WsMessage::Bytes(vec![1, 2, 3])), 1)?;
    expect_output_acked(
        &mut launched,
        1,
        WsOutput::Message(WsMessage::Bytes(vec![1, 2, 3])),
        3,
    )?;
    // The scheduler's disconnect with 1001 (a dropped client): `ws` sees a clean close.
    launched.wire.send(&Frame::WsDisconnect { code: 1001 }, 1)?;
    let outcome = expect_done(&mut launched, 1)?;
    launched
        .wire
        .send(&common::head("GET", "/", &[("host", "app.test")]), 2)?;
    let after = launched.wire.reply(2)?;
    let stderr = stop_once_logged(&mut launched, "closed 1001");
    if outcome != DoneOutcome::Completed {
        return Err(format!("DONE after the disconnect was {outcome:?}"));
    }
    if !stderr.contains("closed 1001") {
        return Err(format!("ws did not read a 1001 close: {stderr}"));
    }
    if after.body != b"alive" {
        return Err("the view did not serve after the websocket closed".to_owned());
    }
    Ok(())
}

/// Six 128 KiB messages reach a view whose `ws` is not reading. The view acknowledges a
/// message only once it has pushed it into the readable side for `ws`, and that side
/// stops taking pushes at its high-water mark: 16 KiB on older Node, 64 KiB on Node 22
/// and later. A 128 KiB message passes either mark on its own, so the view pushes one
/// message, acknowledges it, and keeps the other five in its queue with no `WINDOW`.
/// That count of one rests on the buffering, so the case proves that acks wait for the
/// view's queue, not that nothing is buffered. When `ws` is let read, each of the six
/// is taken and acknowledged once, with its length as its credit. A message that
/// arrives after the app closed its socket is dropped, neither taken nor acknowledged.
fn a_websocket_view_acknowledges_only_what_ws_has_taken(host: &Host) -> Result<(), String> {
    const MESSAGE: usize = 128 * 1024;
    let mut launched = boot_libs(host, "ws-ack", "ws-ack.mjs", WS_ACK)?;
    let result = acks_follow_what_ws_takes(&mut launched, MESSAGE);
    common::kill_and_reap(launched.pid);
    result
}

fn acks_follow_what_ws_takes(launched: &mut Launched, size: usize) -> Result<(), String> {
    launched.wire.send(&connect("/", &[]), 1)?;
    expect_accept(launched, 1, "")?;
    for _ in 0..6 {
        launched
            .wire
            .send(&Frame::WsRecv(WsMessage::Bytes(vec![b'a'; size])), 1)?;
    }
    let mut paused = Vec::new();
    let taken = get_and_watch(launched, 2, "/count", 1, &mut paused)?;
    expect_body(&taken, b"0", "ws took a message while it was not reading")?;
    if windows(&paused) != vec![size as u32] {
        return Err(format!(
            "while ws was paused the view acknowledged {:?}, expected one {size}-byte WINDOW",
            windows(&paused)
        ));
    }

    let mut resumed = Vec::new();
    get_and_watch(launched, 3, "/resume", 1, &mut resumed)?;
    let counted = get_and_watch(launched, 4, "/count", 1, &mut resumed)?;
    expect_body(
        &counted,
        b"6",
        "ws did not take all six messages after the resume",
    )?;
    if windows(&resumed) != vec![size as u32; 5] {
        return Err(format!(
            "after the resume the view acknowledged {:?}, expected five {size}-byte WINDOWs",
            windows(&resumed)
        ));
    }

    let mut closing = Vec::new();
    get_and_watch(launched, 5, "/close", 1, &mut closing)?;
    let close = Frame::WsSend(WsOutput::Close {
        code: 1000,
        reason: String::new(),
    });
    if !closing.contains(&close) {
        return Err(format!(
            "the app's close never reached the view: {closing:?}"
        ));
    }
    launched
        .wire
        .send(&Frame::WsRecv(WsMessage::Bytes(vec![b'z'; 4])), 1)?;
    let mut late = Vec::new();
    let counted = get_and_watch(launched, 6, "/count", 1, &mut late)?;
    if !windows(&late).is_empty() {
        return Err(format!(
            "a message after the close was acknowledged: {:?}",
            windows(&late)
        ));
    }
    expect_body(&counted, b"6", "ws took a message after its close")?;

    launched.wire.send(&Frame::WsDisconnect { code: 1000 }, 1)?;
    match expect_done(launched, 1)? {
        DoneOutcome::Completed => Ok(()),
        other => Err(format!("DONE after the disconnect was {other:?}")),
    }
}

/// Sends `GET path` on stream `id`, and reads the view's frames up to that stream's
/// `DONE`. The `WINDOW`s and `WS_SEND`s the view sent on stream `ws` meanwhile (its
/// `COST`s aside) are appended to `watched`. The view answers in the order it was given
/// frames, so an acknowledgement that arrives before the reply was produced before the
/// request was answered.
fn get_and_watch(
    launched: &mut Launched,
    id: u32,
    path: &str,
    ws: u32,
    watched: &mut Vec<Frame>,
) -> Result<Reply, String> {
    launched
        .wire
        .send(&common::head("GET", path, &[("host", "app.test")]), id)?;
    let mut reply = Reply::default();
    loop {
        let (got, frame) = launched.wire.recv()?;
        if got == ws && !matches!(frame, Frame::Cost { .. }) {
            watched.push(frame);
        } else if got == id && common::cost::apply(&mut reply, id, frame)? {
            return Ok(reply);
        }
    }
}

/// The credit of each `WINDOW` in `frames`, in order.
fn windows(frames: &[Frame]) -> Vec<u32> {
    frames
        .iter()
        .filter_map(|frame| match frame {
            Frame::Window { bytes } => Some(*bytes),
            _ => None,
        })
        .collect()
}

/// Fails unless the reply's body is `want`.
fn expect_body(reply: &Reply, want: &[u8], what: &str) -> Result<(), String> {
    if reply.body == want {
        Ok(())
    } else {
        Err(format!(
            "{what}: the body was {:?}, expected {:?}",
            String::from_utf8_lossy(&reply.body),
            String::from_utf8_lossy(want)
        ))
    }
}

/// How long the view may take to write the line a case waits for after the reply that
/// caused it.
const LINE_WAIT: Duration = Duration::from_secs(10);

/// Reads the view's stderr until it names `needle`, [`LINE_WAIT`] passes, or the pipe
/// closes, and returns what was read. The view writes its close line a moment after the
/// reply that caused it, so one read after the view is killed can miss a line still in
/// flight: the wait is on the line itself. `child::await_pipe_line` is thread-free, since
/// this suite forks its views.
fn stderr_until(stderr: &mut fs::File, needle: &str) -> String {
    child::await_pipe_line(stderr, needle, LINE_WAIT)
}

/// Everything the view has written to stderr, read to the end of the pipe. Call it once
/// the view is stopped or gone: the pipe then holds every line it wrote.
fn drain(launched: &Launched) -> String {
    match launched.stderr.try_clone() {
        Ok(file) => common::stderr_text(file),
        Err(_) => String::new(),
    }
}

/// Stops the view and returns all of its stderr, once the view has written `needle`.
/// The view can write a line after the reply that caused it, so a kill straight after
/// the reply could lose that line: the wait is on the line first, and the drain after the
/// kill reads every line written before it.
fn stop_once_logged(launched: &mut Launched, needle: &str) -> String {
    let mut text = stderr_until(&mut launched.stderr, needle);
    common::kill_and_reap(launched.pid);
    text.push_str(&drain(launched));
    text
}

/// Stops the view and returns all of its stderr, for a case with no line to wait for.
/// Only use it where every line the case checks is written before the frame the case
/// has already read, so the pipe holds it when the view is killed.
fn stop_and_drain(launched: &mut Launched) -> String {
    common::kill_and_reap(launched.pid);
    drain(launched)
}

fn hono_node_ws_echoes_text_and_binary(host: &Host) -> Result<(), String> {
    let mut launched = boot_libs(host, "hono-echo", "hono-echo.mjs", HONO_ECHO)?;
    launched.wire.send(&connect("/echo", &[]), 1)?;
    expect_accept(&mut launched, 1, "")?;
    launched
        .wire
        .send(&Frame::WsRecv(WsMessage::Text("ping me".to_owned())), 1)?;
    expect_output_acked(
        &mut launched,
        1,
        WsOutput::Message(WsMessage::Text("ping me".to_owned())),
        7,
    )?;
    launched
        .wire
        .send(&Frame::WsRecv(WsMessage::Bytes(vec![9, 8, 7])), 1)?;
    expect_output_acked(
        &mut launched,
        1,
        WsOutput::Message(WsMessage::Bytes(vec![9, 8, 7])),
        3,
    )?;
    launched.wire.send(&Frame::WsDisconnect { code: 1000 }, 1)?;
    let outcome = expect_done(&mut launched, 1)?;
    // The app's close event runs just after DONE: a request after it gives the event
    // loop the turn that runs it before the view is stopped.
    launched
        .wire
        .send(&common::head("GET", "/", &[("host", "app.test")]), 2)?;
    let _ = launched.wire.reply(2)?;
    let stderr = stop_once_logged(&mut launched, "closed 1000");
    if outcome != DoneOutcome::Completed {
        return Err(format!("DONE after the disconnect was {outcome:?}"));
    }
    if !stderr.contains("closed 1000") {
        return Err(format!("@hono/node-ws did not read a 1000 close: {stderr}"));
    }
    Ok(())
}

fn no_upgrade_export_refuses_the_connect_with_403(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "no-upgrade", PLAIN)?;
    launched.wire.send(&connect("/echo", &[]), 1)?;
    let body = expect_refusal(&mut launched, 1, 403);
    let stderr = stop_once_logged(
        &mut launched,
        "no upgrade export in entry.mjs, so this websocket is refused with 403",
    );
    if !body?.is_empty() {
        return Err("the 403 carried a body".to_owned());
    }
    if !stderr.contains("no upgrade export in entry.mjs, so this websocket is refused with 403") {
        return Err(format!("the 403 names no cause: {stderr}"));
    }
    Ok(())
}

fn a_handler_that_throws_before_accept_is_a_500_refusal(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "throws", THROWS)?;
    launched.wire.send(&connect("/echo", &[]), 1)?;
    let body = expect_refusal(&mut launched, 1, 500);
    let stderr = stop_once_logged(&mut launched, "the upgrade handler failed: Error");
    if body? != b"handler failed" {
        return Err("the 500 carried more than the fixed body".to_owned());
    }
    if !stderr.contains("the upgrade handler failed: Error") {
        return Err(format!("the failure is not named in plain words: {stderr}"));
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

fn an_explicit_refusal_written_to_the_socket_is_the_refusal(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "explicit-401", EXPLICIT_401)?;
    launched.wire.send(&connect("/echo", &[]), 1)?;
    let reply = launched.wire.reply(1);
    common::kill_and_reap(launched.pid);
    let reply = reply?;
    if reply.status != 401 || reply.body != b"no" {
        return Err(format!("status {} body {:?}", reply.status, reply.body));
    }
    if !reply
        .headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("www-authenticate"))
    {
        return Err("the refusal's own header was dropped".to_owned());
    }
    Ok(())
}

fn a_101_is_accepted_with_its_subprotocol_and_no_handshake_header(
    host: &Host,
) -> Result<(), String> {
    let mut launched = boot(host, "accept-101", RAW_101)?;
    launched
        .wire
        .send(&connect("/chat", &["chat", "other"]), 1)?;
    let headers = expect_accept(&mut launched, 1, "chat")?;
    launched.wire.send(&Frame::WsDisconnect { code: 1000 }, 1)?;
    let outcome = expect_done(&mut launched, 1);
    common::kill_and_reap(launched.pid);
    if outcome? != DoneOutcome::Completed {
        return Err("DONE after the disconnect was not completed".to_owned());
    }
    let names: Vec<(String, Vec<u8>)> = headers
        .iter()
        .map(|(name, value)| (String::from_utf8_lossy(name).into_owned(), value.clone()))
        .collect();
    match names.as_slice() {
        [(name, value)] if name.eq_ignore_ascii_case("x-app") && value == b"1" => Ok(()),
        other => Err(format!(
            "WS_ACCEPT carried {other:?}: only the app's own header belongs there"
        )),
    }
}

/// An app ping goes out as a `WS_SEND` ping, and the view answers the scheduler's
/// disconnect and serves the next request.
fn an_app_ping_is_sent_as_a_ws_send_ping_and_the_view_survives(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "ping", &raw_frame(PING))?;
    launched.wire.send(&connect("/", &[]), 1)?;
    expect_accept(&mut launched, 1, "")?;
    expect_output(&mut launched, 1, WsOutput::Ping(Vec::new()))?;
    launched.wire.send(&Frame::WsDisconnect { code: 1000 }, 1)?;
    let outcome = expect_done(&mut launched, 1)?;
    launched
        .wire
        .send(&common::head("GET", "/", &[("host", "app.test")]), 2)?;
    let after = launched.wire.reply(2)?;
    common::kill_and_reap(launched.pid);
    if outcome != DoneOutcome::Completed || after.body != b"alive" {
        return Err("the view did not survive a sent ping".to_owned());
    }
    Ok(())
}

/// An unsolicited pong is dropped: the next message is the first frame sent.
fn an_app_pong_is_dropped_and_the_next_message_is_sent(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "pong", &raw_frame(PONG_THEN_TEXT))?;
    launched.wire.send(&connect("/", &[]), 1)?;
    expect_accept(&mut launched, 1, "")?;
    let result = expect_output(
        &mut launched,
        1,
        WsOutput::Message(WsMessage::Text("x".to_owned())),
    );
    common::kill_and_reap(launched.pid);
    result
}

/// A ping over 125 bytes, written by hand, is a malformed control frame: the view
/// closes `1002`, never `1003`.
fn an_oversize_hand_written_ping_is_refused_1002(host: &Host) -> Result<(), String> {
    let zeros = vec!["0"; 126].join(", ");
    let frame = format!("[0x89, 126, 0, 126, {zeros}]");
    let mut launched = boot(host, "ping-oversize", &raw_frame(&frame))?;
    launched.wire.send(&connect("/", &[]), 1)?;
    expect_accept(&mut launched, 1, "")?;
    let result = expect_close(&mut launched, 1, 1002);
    common::kill_and_reap(launched.pid);
    result
}

/// A ping with FIN clear, written by hand, is a fragmented control frame: `1002`.
fn a_fin_clear_hand_written_ping_is_refused_1002(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "ping-fin-clear", &raw_frame("[0x09, 0x00]"))?;
    launched.wire.send(&connect("/", &[]), 1)?;
    expect_accept(&mut launched, 1, "")?;
    let result = expect_close(&mut launched, 1, 1002);
    common::kill_and_reap(launched.pid);
    result
}

/// `ws.terminate()` on an accepted socket is a destroy without an error, so the
/// client is closed `1001` (going away), not `1011`.
fn a_terminate_after_accept_closes_1001(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "terminate", RAW_TERMINATE)?;
    launched.wire.send(&connect("/", &[]), 1)?;
    expect_accept(&mut launched, 1, "")?;
    let result = expect_close(&mut launched, 1, 1001);
    common::kill_and_reap(launched.pid);
    result
}

/// Twenty empty pings, then a message 1 048 560 bytes long. The shim's credit is one
/// window (1 048 576 bytes) less what its frames spent: an empty ping costs one byte,
/// as the scheduler charges it, so 1 048 556 is left, and the message waits for the
/// window. A shim that charged a ping 0 bytes would send it at once, a byte further
/// than the scheduler can pay for, and the scheduler would close the socket `1013`.
const EMPTY_PINGS: &str = "import { WebSocketServer } from 'ws';
const wss = new WebSocketServer({ noServer: true });
wss.on('connection', (ws) => {
  for (let i = 0; i < 20; i++) ws.ping();
  ws.send(Buffer.alloc(1048560, 7));
});
export function upgrade(req, socket, head) {
  wss.handleUpgrade(req, socket, head, (ws) => wss.emit('connection', ws, req));
}
export default function handler(req, res) {
  res.end('alive');
}
";

/// Empty pings spend one byte each, so a message past what they leave waits for its
/// window, and the scheduler's `WINDOW` releases it.
fn empty_pings_spend_a_byte_each_and_a_message_waits_for_its_window(
    host: &Host,
) -> Result<(), String> {
    let mut launched = boot_libs(host, "empty-pings", "empty-pings.mjs", EMPTY_PINGS)?;
    launched.wire.send(&connect("/", &[]), 1)?;
    expect_accept(&mut launched, 1, "")?;
    for _ in 0..20 {
        expect_output(&mut launched, 1, WsOutput::Ping(Vec::new()))?;
    }
    // Held: nothing reaches the scheduler until the window grants the message's bytes.
    launched.wire.quiet_for(Duration::from_millis(500))?;
    launched.wire.send(&Frame::Window { bytes: 4 }, 1)?;
    let result = expect_output(
        &mut launched,
        1,
        WsOutput::Message(WsMessage::Bytes(vec![7; 1_048_560])),
    );
    common::kill_and_reap(launched.pid);
    result
}

fn a_fragmented_message_is_refused_with_1003(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "fragment", &raw_frame(FRAGMENT))?;
    launched.wire.send(&connect("/", &[]), 1)?;
    expect_accept(&mut launched, 1, "")?;
    let result = expect_close(&mut launched, 1, 1003);
    common::kill_and_reap(launched.pid);
    result
}

fn a_continuation_frame_is_refused_with_1003(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "continuation", &raw_frame(CONTINUATION))?;
    launched.wire.send(&connect("/", &[]), 1)?;
    expect_accept(&mut launched, 1, "")?;
    let result = expect_close(&mut launched, 1, 1003);
    common::kill_and_reap(launched.pid);
    result
}

/// A message over the frame limit is a fault: the view ends, and sends no part of it.
fn an_outbound_frame_over_the_frame_limit_is_a_fault(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "oversize", &raw_frame(OVERSIZE))?;
    launched.wire.send(&connect("/", &[]), 1)?;
    expect_accept(&mut launched, 1, "")?;
    let status = common::wait_exit(launched.pid, common::WAIT_LIMIT)?;
    let stderr = common::stderr_text(launched.stderr);
    if status.code() != Some(1) {
        return Err(format!("expected exit 1, got {status}: {stderr}"));
    }
    if !stderr.contains("over the") {
        return Err(format!("the fault names no limit: {stderr}"));
    }
    Ok(())
}

/// `WS_RECV` before accept is out of order: the view exits cleanly, and no panic.
fn a_ws_recv_before_accept_is_a_fault_that_exits_cleanly(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "early-recv", SILENT)?;
    launched.wire.send(&connect("/", &[]), 1)?;
    launched
        .wire
        .send(&Frame::WsRecv(WsMessage::Text("early".to_owned())), 1)?;
    let status = common::wait_exit(launched.pid, common::WAIT_LIMIT)?;
    let stderr = common::stderr_text(launched.stderr);
    if status.code() != Some(1) {
        return Err(format!("expected exit 1, got {status}: {stderr}"));
    }
    if !stderr.contains("the scheduler sent a websocket message on a socket that is connecting") {
        return Err(format!("the fault names no state: {stderr}"));
    }
    Ok(())
}

fn a_disconnect_for_a_stream_that_never_connected_is_a_fault(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "stray-disconnect", PLAIN)?;
    launched.wire.send(&Frame::WsDisconnect { code: 1001 }, 7)?;
    let status = common::wait_exit(launched.pid, common::WAIT_LIMIT)?;
    let stderr = common::stderr_text(launched.stderr);
    if status.code() != Some(1)
        || !stderr.contains("the scheduler closed upgrade 7, which is not open")
    {
        return Err(format!("expected a named exit 1, got {status}: {stderr}"));
    }
    Ok(())
}

/// A close code the wire does not carry (1005) is a decode fault: the view exits
/// with the codec's reason, and nothing else.
fn a_disconnect_with_a_code_the_wire_does_not_carry_is_a_decode_fault(
    host: &Host,
) -> Result<(), String> {
    let mut launched = boot(host, "bad-code", RAW_101)?;
    launched.wire.send(&connect("/chat", &["chat"]), 1)?;
    expect_accept(&mut launched, 1, "chat")?;
    let mut bytes = Vec::new();
    Limits::default()
        .encode(&Frame::WsDisconnect { code: 1001 }, 1, &mut bytes)
        .map_err(|err| err.to_string())?;
    let len = bytes.len();
    bytes[len - 2..].copy_from_slice(&1005_u16.to_le_bytes());
    launched.wire.send_raw(&bytes)?;
    let status = common::wait_exit(launched.pid, common::WAIT_LIMIT)?;
    let stderr = common::stderr_text(launched.stderr);
    if status.code() != Some(1) || !stderr.contains("view.chan") {
        return Err(format!(
            "expected a view.chan exit 1, got {status}: {stderr}"
        ));
    }
    Ok(())
}

/// Two 600 KiB binary messages, each in one unmasked frame, after the `101`: the second
/// is past the first download window once the first is sent.
const TWO_BIG: &str = r#"export function upgrade(req, socket) {
  socket.write('HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n');
  const big = Buffer.alloc(600 * 1024, 7);
  const header = Buffer.alloc(10);
  header[0] = 0x82;
  header[1] = 127;
  header.writeBigUInt64BE(BigInt(big.length), 2);
  const frame = Buffer.concat([header, big]);
  socket.write(frame);
  socket.write(frame);
}
export default function handler(req, res) {
  res.end('alive');
}
"#;

/// An upgrade that never accepts and never refuses: its promise stays pending.
const NEVER_ACCEPTS: &str = r#"export async function upgrade() {
  await new Promise(() => {});
}
export default function handler(req, res) {
  res.end('alive');
}
"#;

/// Accepts, then throws: the socket is closed 1011 with the handler's failure as the
/// reason, and the view keeps serving.
const FAILS_AFTER_ACCEPT: &str = r#"export function upgrade(req, socket) {
  socket.write('HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n');
  throw new Error('after the accept');
}
export default function handler(req, res) {
  res.end('alive');
}
"#;

/// A write that is not an HTTP head: the view ends with a plain line.
const BAD_HANDSHAKE: &str = r#"export function upgrade(req, socket) {
  socket.write('HTTPX nonsense\r\n\r\n');
}
export default function handler(req, res) {
  res.end('alive');
}
"#;

/// A refusal written in 64 KiB writes, 2 MiB in all. Sixteen writes fill the window
/// exactly; the seventeenth finds no credit and cuts the answer off, so exactly the
/// window goes out. A `/chat` upgrade is accepted, so a follow-up upgrade on the same
/// view is answered too.
const REFUSAL_FLOOD: &str = r#"export function upgrade(req, socket) {
  if (req.url !== '/refuse') {
    socket.write('HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n');
    return;
  }
  socket.write('HTTP/1.1 401 Unauthorized\r\nContent-Length: 2097152\r\n\r\n');
  for (let i = 0; i < 32; i++) socket.write(Buffer.alloc(64 * 1024, 65));
}
export default function handler(req, res) {
  res.end('alive');
}
"#;

/// A refusal whose head and body arrive in one write, the body exactly the window.
const EXACT_WINDOW_REFUSAL: &str = r#"export function upgrade(req, socket) {
  socket.end(Buffer.concat([Buffer.from('HTTP/1.1 401 Unauthorized\r\nContent-Length: 1048576\r\n\r\n'), Buffer.alloc(1024 * 1024, 65)]));
}
export default function handler(req, res) {
  res.end('alive');
}
"#;

/// 2 MiB in the head's own write: the body is the rest of that write.
const REST_FLOOD: &str = r#"export function upgrade(req, socket) {
  socket.write(Buffer.concat([Buffer.from('HTTP/1.1 401 Unauthorized\r\nContent-Length: 2097152\r\n\r\n'), Buffer.alloc(2 * 1024 * 1024, 65)]));
}
export default function handler(req, res) {
  res.end('alive');
}
"#;

/// The window and one byte more, in the head's own write.
const WINDOW_PLUS_ONE: &str = r#"export function upgrade(req, socket) {
  socket.write(Buffer.concat([Buffer.from('HTTP/1.1 401 Unauthorized\r\nContent-Length: 1048577\r\n\r\n'), Buffer.alloc(1024 * 1024 + 1, 65)]));
}
export default function handler(req, res) {
  res.end('alive');
}
"#;

/// A head, then a body that straddles the window in two writes: the first leaves 100
/// bytes of credit, and the second sends those 100 bytes before the cut.
const STRADDLE: &str = r#"export function upgrade(req, socket) {
  socket.write('HTTP/1.1 401 Unauthorized\r\nContent-Length: 1048576\r\n\r\n');
  socket.write(Buffer.alloc(1024 * 1024 - 100, 65));
  socket.write(Buffer.alloc(200, 65));
}
export default function handler(req, res) {
  res.end('alive');
}
"#;

/// A head, the window's body, then one more window's body 500 ms later. The test grants
/// that window (WINDOW) as soon as the first one has arrived, so the answer ends whole.
const GRANTED_REFUSAL: &str = r#"export function upgrade(req, socket) {
  socket.write('HTTP/1.1 401 Unauthorized\r\nContent-Length: 2097152\r\n\r\n');
  socket.write(Buffer.alloc(1024 * 1024, 65));
  setTimeout(() => socket.end(Buffer.alloc(1024 * 1024, 65)), 500);
}
export default function handler(req, res) {
  res.end('alive');
}
"#;

/// Ends stream 1, which is still connecting, with `end`. The view answers DONE
/// aborted, then serves stream 2. Returns the view's stderr, read once it has logged
/// `needle`.
fn end_a_pending_upgrade(
    host: &Host,
    name: &str,
    source: &str,
    end: Frame,
    needle: &str,
) -> Result<String, String> {
    let mut launched = boot(host, name, source)?;
    launched.wire.send(&connect("/", &[]), 1)?;
    launched.wire.send(&end, 1)?;
    let outcome = expect_done(&mut launched, 1);
    launched
        .wire
        .send(&common::head("GET", "/", &[("host", "app.test")]), 2)?;
    let after = launched.wire.reply(2);
    let stderr = stop_once_logged(&mut launched, needle);
    if outcome? != DoneOutcome::Aborted {
        return Err(format!("DONE after the end was not aborted: {stderr}"));
    }
    let after = after?;
    if after.status != 200 || after.body != b"alive" {
        return Err("the view did not serve after the upgrade was ended".to_owned());
    }
    Ok(stderr)
}

/// The client leaves before accept: DONE aborted, no head written, and the view keeps serving.
fn a_disconnect_before_accept_aborts_with_done_and_the_view_keeps_serving(
    host: &Host,
) -> Result<(), String> {
    let stderr = end_a_pending_upgrade(
        host,
        "pre-accept-disconnect",
        SILENT,
        Frame::WsDisconnect { code: 1013 },
        "the client left before the upgrade was accepted",
    )?;
    if !stderr.contains("the client left before the upgrade was accepted") {
        return Err(format!("the client leaving is not named: {stderr}"));
    }
    Ok(())
}

/// The scheduler's timeout (CANCEL) for an upgrade that never accepted: aborted, and
/// the timeout is named.
fn a_cancel_while_connecting_aborts_and_names_the_timeout(host: &Host) -> Result<(), String> {
    let stderr = end_a_pending_upgrade(
        host,
        "cancel-connecting",
        SILENT,
        Frame::Cancel,
        "the upgrade handler did not accept or refuse in time",
    )?;
    if !stderr.contains("the upgrade handler did not accept or refuse in time") {
        return Err(format!("the timeout is not named: {stderr}"));
    }
    Ok(())
}

/// A CANCEL while a handler awaits forever: the handler's socket is abandoned.
fn a_cancel_while_the_handler_never_accepts_aborts_with_done(host: &Host) -> Result<(), String> {
    let stderr = end_a_pending_upgrade(
        host,
        "cancel-never",
        NEVER_ACCEPTS,
        Frame::Cancel,
        "the upgrade handler did not accept or refuse in time",
    )?;
    if !stderr.contains("the upgrade handler did not accept or refuse in time") {
        return Err(format!("the timeout is not named: {stderr}"));
    }
    Ok(())
}

/// A CANCEL after accept is an abort too: DONE aborted, and the view serves on.
fn a_cancel_after_accept_aborts_with_done(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "cancel-open", RAW_101)?;
    launched.wire.send(&connect("/chat", &["chat"]), 1)?;
    expect_accept(&mut launched, 1, "chat")?;
    launched.wire.send(&Frame::Cancel, 1)?;
    let outcome = expect_done(&mut launched, 1);
    launched
        .wire
        .send(&common::head("GET", "/", &[("host", "app.test")]), 2)?;
    let after = launched.wire.reply(2);
    common::kill_and_reap(launched.pid);
    if outcome? != DoneOutcome::Aborted {
        return Err("DONE after a CANCEL on an open socket was not aborted".to_owned());
    }
    if after?.body != b"alive" {
        return Err("the view did not serve after a CANCEL on an open socket".to_owned());
    }
    Ok(())
}

/// A WINDOW from the scheduler pays for the message held behind it: the second 600 KiB
/// message is sent only once the credit is granted, and then it is sent whole.
fn a_window_lets_the_next_message_out(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "window-grant", TWO_BIG)?;
    launched.wire.send(&connect("/", &[]), 1)?;
    expect_accept(&mut launched, 1, "")?;
    let message = WsOutput::Message(WsMessage::Bytes(vec![7; BIG]));
    expect_output(&mut launched, 1, message.clone())?;
    launched
        .wire
        .send(&Frame::Window { bytes: BIG as u32 }, 1)?;
    let second = expect_output(&mut launched, 1, message);
    common::kill_and_reap(launched.pid);
    second
}

/// A `WS_RECV` after the stream's DONE is out of order: the view ends with a plain line.
fn a_websocket_message_after_done_is_a_fault(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "message-after-done", RAW_101)?;
    launched.wire.send(&connect("/chat", &["chat"]), 1)?;
    expect_accept(&mut launched, 1, "chat")?;
    launched.wire.send(&Frame::WsDisconnect { code: 1000 }, 1)?;
    expect_done(&mut launched, 1)?;
    launched
        .wire
        .send(&Frame::WsRecv(WsMessage::Text("late".to_owned())), 1)?;
    let status = common::wait_exit(launched.pid, common::WAIT_LIMIT)?;
    let stderr = common::stderr_text(launched.stderr);
    if status.code() != Some(1) || !stderr.contains("which has ended") {
        return Err(format!("expected a named exit 1, got {status}: {stderr}"));
    }
    Ok(())
}

/// A handler that throws after accept closes its client 1011 with its failure as the
/// reason, and the view names the failure in plain words.
fn a_failure_after_accept_closes_1011_with_the_failure_as_its_reason(
    host: &Host,
) -> Result<(), String> {
    let mut launched = boot(host, "fails-after-accept", FAILS_AFTER_ACCEPT)?;
    launched.wire.send(&connect("/", &[]), 1)?;
    expect_accept(&mut launched, 1, "")?;
    let closed = expect_output(
        &mut launched,
        1,
        WsOutput::Close {
            code: 1011,
            reason: "handler failed".to_owned(),
        },
    );
    launched.wire.send(&Frame::WsDisconnect { code: 1011 }, 1)?;
    let outcome = expect_done(&mut launched, 1);
    let stderr = stop_once_logged(&mut launched, "the upgrade handler failed: Error");
    closed?;
    if outcome? != DoneOutcome::Completed {
        return Err("DONE after the failed socket was not completed".to_owned());
    }
    if !stderr.contains("the upgrade handler failed: Error") {
        return Err(format!("the failure is not named: {stderr}"));
    }
    Ok(())
}

/// A socket written something that is not a handshake ends the view with a plain line.
fn a_bad_handshake_written_to_the_socket_ends_the_view_in_plain_words(
    host: &Host,
) -> Result<(), String> {
    let mut launched = boot(host, "bad-handshake", BAD_HANDSHAKE)?;
    launched.wire.send(&connect("/", &[]), 1)?;
    let status = common::wait_exit(launched.pid, common::WAIT_LIMIT)?;
    let stderr = common::stderr_text(launched.stderr);
    if status.code() != Some(1) || !stderr.contains("wrote a bad handshake or body") {
        return Err(format!("expected a named exit 1, got {status}: {stderr}"));
    }
    Ok(())
}

/// A refusal body past its window is cut off: the window's bytes go out, then RESP_ABORT
/// and DONE errored, once. The view is not faulted: a CANCEL for the cut-off stream sends
/// nothing, and the next upgrade on the same view is accepted and served.
fn a_refusal_body_over_the_window_is_cut_off_and_the_view_keeps_serving(
    host: &Host,
) -> Result<(), String> {
    let mut launched = boot(host, "refusal-flood", REFUSAL_FLOOD)?;
    launched.wire.send(&connect("/refuse", &[]), 1)?;
    let refused = launched.wire.reply(1);
    let outcome = refused.and_then(|reply| {
        if reply.status != 401
            || reply.body != vec![b'A'; WINDOW]
            || !reply.aborted
            || reply.done != Some(DoneOutcome::Errored)
        {
            return Err(format!(
                "the flood was not cut off at the window: status {}, {} body bytes, aborted {}, done {:?}",
                reply.status,
                reply.body.len(),
                reply.aborted,
                reply.done
            ));
        }
        launched.wire.send(&Frame::Cancel, 1)?;
        launched.wire.send(&connect("/chat", &[]), 2)?;
        match next(&mut launched, 2)? {
            Frame::WsAccept { subprotocol, .. } if subprotocol.is_empty() => {}
            other => return Err(format!("the next upgrade was not accepted: {other:?}")),
        }
        launched.wire.send(&Frame::WsDisconnect { code: 1000 }, 2)?;
        if expect_done(&mut launched, 2)? != DoneOutcome::Completed {
            return Err("DONE after the next upgrade's disconnect was not completed".to_owned());
        }
        launched
            .wire
            .send(&common::head("GET", "/", &[("host", "app.test")]), 3)?;
        if launched.wire.reply(3)?.body != b"alive" {
            return Err("the view did not serve after the cut-off refusal".to_owned());
        }
        Ok(())
    });
    let stderr = stop_once_logged(&mut launched, CUT_LINE);
    outcome?;
    check_named_cut(&stderr)
}

/// A refusal body exactly the window's size is delivered whole, and its DONE completes.
fn a_refusal_body_exactly_at_the_window_is_delivered_whole(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "refusal-exact", EXACT_WINDOW_REFUSAL)?;
    launched.wire.send(&connect("/", &[]), 1)?;
    let reply = launched.wire.reply(1);
    // No line follows a completed refusal: a cut is logged before the RESP_ABORT that the
    // reply would show, so the DONE this reply waited for orders the view's stderr.
    let stderr = stop_and_drain(&mut launched);
    let reply = reply?;
    if reply.status != 401
        || reply.body != vec![b'A'; WINDOW]
        || reply.aborted
        || reply.done != Some(DoneOutcome::Completed)
    {
        return Err(format!(
            "the window-sized refusal was not delivered whole: status {}, {} body bytes, aborted {}, done {:?}: {stderr}",
            reply.status,
            reply.body.len(),
            reply.aborted,
            reply.done
        ));
    }
    if stderr.contains("cut off") {
        return Err(format!("a body at the window was cut off: {stderr}"));
    }
    Ok(())
}

/// The view's stderr names the cut, and records no fault.
fn check_named_cut(stderr: &str) -> Result<(), String> {
    if !stderr.contains(CUT_LINE) {
        return Err(format!("the cut names no cause: {stderr}"));
    }
    if stderr.contains("bad handshake") || stderr.contains("view.chan") {
        return Err(format!("the view faulted on the refusal: {stderr}"));
    }
    Ok(())
}

/// The view's plain line for a refusal cut at the window.
const CUT_LINE: &str = "the refusal body of this websocket is over the 1048576 bytes granted to it so far, so it is cut off";

/// The cut answer: status 401, exactly the window's bytes, RESP_ABORT, then DONE errored.
fn check_cut(reply: &common::Reply) -> Result<(), String> {
    if reply.status != 401
        || reply.body != vec![b'A'; WINDOW]
        || !reply.aborted
        || reply.done != Some(DoneOutcome::Errored)
    {
        return Err(format!(
            "the refusal was not cut at the window: status {}, {} body bytes, aborted {}, done {:?}",
            reply.status,
            reply.body.len(),
            reply.aborted,
            reply.done
        ));
    }
    Ok(())
}

/// Boots `source`, sends one upgrade to `/`, and returns its answer and the view's stderr,
/// read once the view has logged the cut: each caller's refusal is cut at the window.
fn refuse_once(host: &Host, name: &str, source: &str) -> Result<(common::Reply, String), String> {
    let mut launched = boot(host, name, source)?;
    launched.wire.send(&connect("/", &[]), 1)?;
    let reply = launched.wire.reply(1);
    let stderr = stop_once_logged(&mut launched, CUT_LINE);
    let reply = reply.map_err(|err| format!("{err}; the view said: {stderr}"))?;
    Ok((reply, stderr))
}

/// Reads stream 1 to its DONE like `Wire::reply`, and sends one `WINDOW` of the
/// window's size as soon as the window's worth of body has arrived.
fn reply_granting_once(launched: &mut Launched) -> Result<common::Reply, String> {
    let mut reply = common::Reply::default();
    let mut granted = false;
    loop {
        let (id, frame) = launched.wire.recv()?;
        if id != 1 {
            continue;
        }
        match frame {
            Frame::RespHead(head) => reply.status = head.status,
            Frame::RespBody(bytes) => reply.body.extend_from_slice(&bytes),
            Frame::RespAbort { .. } => reply.aborted = true,
            Frame::Done { outcome } => {
                reply.done = Some(outcome);
                return Ok(reply);
            }
            Frame::RespEnd | Frame::Window { .. } | Frame::Cost { .. } => {}
            other => return Err(format!("stream 1: unexpected {other:?}")),
        }
        if !granted && reply.body.len() == WINDOW {
            granted = true;
            launched.wire.send(
                &Frame::Window {
                    bytes: WINDOW as u32,
                },
                1,
            )?;
        }
    }
}

/// The body that overflows in the head's own write is cut at the window: exactly the
/// window goes out, then RESP_ABORT and DONE errored.
fn a_refusal_body_in_the_rest_of_the_head_is_cut_at_the_window(host: &Host) -> Result<(), String> {
    let (reply, stderr) = refuse_once(host, "refusal-rest", REST_FLOOD)?;
    check_cut(&reply)?;
    check_named_cut(&stderr)
}

/// One byte past the window in the head's own write: the window is delivered, then the cut.
fn a_refusal_body_one_byte_past_the_window_delivers_exactly_the_window(
    host: &Host,
) -> Result<(), String> {
    let (reply, stderr) = refuse_once(host, "refusal-plus-one", WINDOW_PLUS_ONE)?;
    check_cut(&reply)?;
    check_named_cut(&stderr)
}

/// A body that straddles the window: the bytes that fit go out, and the rest is cut.
fn a_refusal_body_straddling_the_window_delivers_the_bytes_that_fit(
    host: &Host,
) -> Result<(), String> {
    let (reply, stderr) = refuse_once(host, "refusal-straddle", STRADDLE)?;
    check_cut(&reply)?;
    check_named_cut(&stderr)
}

/// A WINDOW granted mid-refusal pays for the body past the first window: the answer
/// ends whole, with DONE completed and no cut.
fn a_window_grant_mid_refusal_lets_a_body_past_the_window_through_whole(
    host: &Host,
) -> Result<(), String> {
    let mut launched = boot(host, "refusal-granted", GRANTED_REFUSAL)?;
    launched.wire.send(&connect("/", &[]), 1)?;
    let reply = reply_granting_once(&mut launched);
    // As for the exact-window refusal: the DONE the reply waited for orders the stderr.
    let stderr = stop_and_drain(&mut launched);
    let reply = reply.map_err(|err| format!("{err}; the view said: {stderr}"))?;
    if reply.status != 401
        || reply.body != vec![b'A'; 2 * WINDOW]
        || reply.aborted
        || reply.done != Some(DoneOutcome::Completed)
    {
        return Err(format!(
            "the granted refusal was not whole: status {}, {} body bytes, aborted {}, done {:?}: {stderr}",
            reply.status,
            reply.body.len(),
            reply.aborted,
            reply.done
        ));
    }
    if stderr.contains("cut off") {
        return Err(format!("a granted body was cut off: {stderr}"));
    }
    Ok(())
}

/// A head, one window of body, then one window and a byte more 500 ms later. The test
/// grants one window once the first has arrived, so the view's credit is two windows in
/// all, and the body is cut at two windows, one byte short of the second write.
const GRANT_THEN_CUT: &str = r#"export function upgrade(req, socket) {
  socket.write('HTTP/1.1 401 Unauthorized\r\nContent-Length: 3145728\r\n\r\n');
  socket.write(Buffer.alloc(1024 * 1024, 65));
  setTimeout(() => socket.end(Buffer.alloc(1024 * 1024 + 1, 65)), 500);
}
export default function handler(req, res) {
  res.end('alive');
}
"#;

/// The cut line after one granted window: the credit granted in total, two windows.
const CUT_AFTER_GRANT: &str = "the refusal body of this websocket is over the 2097152 bytes granted to it so far, so it is cut off";

/// A refusal cut after a grant names the credit the stream was granted in total, not the
/// initial window: the answer is exactly two windows, then RESP_ABORT and DONE errored.
fn a_refusal_cut_after_a_grant_names_the_credit_granted_in_total(
    host: &Host,
) -> Result<(), String> {
    let mut launched = boot(host, "refusal-grant-cut", GRANT_THEN_CUT)?;
    launched.wire.send(&connect("/", &[]), 1)?;
    let reply = reply_granting_once(&mut launched);
    let stderr = stop_once_logged(&mut launched, CUT_AFTER_GRANT);
    let reply = reply.map_err(|err| format!("{err}; the view said: {stderr}"))?;
    if reply.status != 401
        || reply.body != vec![b'A'; 2 * WINDOW]
        || !reply.aborted
        || reply.done != Some(DoneOutcome::Errored)
    {
        return Err(format!(
            "the granted refusal was not cut at two windows: status {}, {} body bytes, aborted {}, done {:?}: {stderr}",
            reply.status,
            reply.body.len(),
            reply.aborted,
            reply.done
        ));
    }
    if !stderr.contains(CUT_AFTER_GRANT) {
        return Err(format!(
            "the cut does not name the granted credit: {stderr}"
        ));
    }
    if stderr.contains(CUT_LINE) {
        return Err(format!(
            "the cut still names only the initial bytes: {stderr}"
        ));
    }
    Ok(())
}

/// `serve` mode never loads Vite, even with Vite installed beside the entry.
fn serve_mode_never_loads_vite_even_when_vite_is_installed(host: &Host) -> Result<(), String> {
    let project = install_fixture("node-vite", "node_modules/vite/package.json")?;
    let entry = project.join("serve-entry.mjs");
    common::write_file(&entry, PLAIN)?;
    let root = common::scratch("serve-no-vite")?;
    let runtime = common::prepare(host, &root.join("boot"), &entry)?;
    let mut launched = common::launch(&runtime, &project, common::swapped_env())?;
    launched.wire.ready()?;
    launched
        .wire
        .send(&common::head("GET", "/", &[("host", "app.test")]), 1)?;
    let reply = launched.wire.reply(1);
    // The view logs the export it serves before it answers, so that line is the wait.
    let stderr = stop_once_logged(&mut launched, "serving the");
    if reply?.body != b"alive" {
        return Err("serve mode did not answer the entry".to_owned());
    }
    if !stderr.contains("serving the") {
        return Err(format!("serve mode never logged its export: {stderr}"));
    }
    if stderr.contains("vite") {
        return Err(format!("serve mode named Vite: {stderr}"));
    }
    Ok(())
}

/// The websocket facade is pinned with the bootstrap: a rewrite is refused, and it
/// names `upgrade`.
fn the_upgrade_module_is_pinned_like_the_bootstrap(host: &Host) -> Result<(), String> {
    let root = common::scratch("upgrade-pin")?;
    let entry = root.join("app/entry.mjs");
    common::write_file(&entry, PLAIN)?;
    let runtime = common::prepare(host, &root.join("boot"), &entry)?;
    runtime.verify_pins().map_err(|err| err.to_string())?;
    let upgrade = runtime.bootstrap_path().with_file_name("upgrade.mjs");
    let dir = upgrade
        .parent()
        .ok_or("the upgrade module has no directory")?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).map_err(|err| err.to_string())?;
    fs::set_permissions(&upgrade, fs::Permissions::from_mode(0o644))
        .map_err(|err| err.to_string())?;
    common::write_file(&upgrade, "export class UpgradeSocket {}\n")?;
    match runtime.verify_pins() {
        Err(NodeError::Replaced {
            what: "upgrade", ..
        }) => Ok(()),
        Ok(()) => Err("a rewritten upgrade module passed its pin".to_owned()),
        Err(err) => Err(format!("a rewritten upgrade module was refused as {err}")),
    }
}
