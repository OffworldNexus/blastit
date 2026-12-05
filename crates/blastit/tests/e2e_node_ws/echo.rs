#![allow(clippy::unwrap_used, clippy::expect_used)]
//! The websocket path of a Node view (ADR-0018 point 8) through the real `blastit
//! dev`, over a real TCP socket (TESTING_PLAN.md: "WebSockets in development",
//! "WebSockets in production").
//!
//! The apps are the two libraries the upgrade facade must run unchanged: `ws`, and
//! `@hono/node-ws` over Hono (`crates/blastit-view-node/tests/fixtures/node-ws`).
//! Each leg runs on every Node under test (22, 24, 26), one boot at a time, and
//! speaks the wire with `common/ws_wire.rs`, which masks what it sends as a browser
//! does. The legs prove:
//!
//! * text and binary echo both ways, a 70 000-byte binary message included, and the
//!   app received each kind;
//! * the `101` answers `Sec-WebSocket-Accept` for RFC 6455's worked key, and never
//!   carries `Sec-WebSocket-Extensions` (permessage-deflate is not negotiated);
//! * a client that drops its TCP connection without a close frame reaches the app
//!   as a `close` with `1001`, never `1006`, and the view keeps serving;
//! * the app ends its own accepted socket with `ws.terminate()`: the client is closed
//!   `1001` (going away), and the view keeps the same process.
//!
//! The boot is an unprivileged `blastit dev` in serve mode (no Vite config): the same
//! route and upgrade code a deployment runs, without its uid isolation. The root
//! deployment (`make e2e-root`, a root-owned staged binary) is not run by this file.
//!
//! What is not proven here: an out-of-order frame from the view (`WS_CONNECT` on an
//! open socket) cannot be made from application code on the real binary, so its
//! `1011` and view recycle are proven by `blastit-scheduler/tests/websocket_order.rs`
//! and `blastit-view-node/tests/critical_node_ws.rs`.

use crate::node_boot::{Boot, NodeUnderTest, for_each_node};
use crate::ws_wire::{ACCEPT, Msg, Socket, upgrade};
use serde_json::json;

/// The `ws` echo entry, served on every path.
const WS_BLASTFILE: &str = "app \"ws\"\n\nentrypoint node \"ws-echo.mjs\"\n\nview site \"/*\" {}\n";
/// The `@hono/node-ws` echo entry, served at `/echo`.
const HONO_BLASTFILE: &str =
    "app \"hono\"\n\nentrypoint node \"hono-echo.mjs\"\n\nview site \"/*\" {}\n";

/// Upgrades `path` and asserts the `101`: the RFC accept, and no extension. Returns
/// the open socket.
fn accepted(boot: &Boot, path: &str, line: &str) -> Socket {
    // The client offers an extension the facade must never negotiate.
    let offer = [("Sec-WebSocket-Extensions", "permessage-deflate")];
    let (answer, socket) = upgrade(boot.port, path, &offer)
        .unwrap_or_else(|err| panic!("{line}: upgrade {path}: {err}\n{}", boot.log()));
    assert_eq!(
        answer.status,
        101,
        "{line}: {path} is accepted:\n{}\n{}",
        answer.head,
        boot.log()
    );
    assert!(
        answer
            .head
            .contains(&format!("Sec-WebSocket-Accept: {ACCEPT}")),
        "{line}: RFC 6455 §4.2.2 accept:\n{}",
        answer.head
    );
    assert!(
        !answer
            .head
            .to_ascii_lowercase()
            .contains("sec-websocket-extensions"),
        "{line}: a 101 never negotiates an extension:\n{}",
        answer.head
    );
    socket.expect("a 101 carries the open socket")
}

/// Text, a 256-byte binary, and a 70 000-byte binary (a 64-bit length), each echoed
/// back unchanged.
fn echo_both_ways(socket: &mut Socket, line: &str) {
    socket.send_text("hello").unwrap();
    assert_eq!(socket.next().unwrap(), Msg::Text("hello".into()), "{line}");
    let bytes: Vec<u8> = (0..=255).collect();
    socket.send_binary(&bytes).unwrap();
    assert_eq!(socket.next().unwrap(), Msg::Binary(bytes), "{line}");
    let big = vec![0x61_u8; 70_000];
    socket.send_binary(&big).unwrap();
    assert_eq!(socket.next().unwrap(), Msg::Binary(big), "{line}");
}

/// The `ws` echo: text and binary echo both ways, and the app received each kind.
#[test]
fn ws_echoes_text_and_binary_both_ways_and_the_app_sees_both() {
    for_each_node("node-ws", "ws-echo", WS_BLASTFILE, &[], |boot, node| {
        let line = node.version.as_str();
        let mut socket = accepted(boot, "/", line);
        echo_both_ways(&mut socket, line);
        assert_eq!(
            boot.json("/received"),
            json!(["text", "binary", "binary"]),
            "{line}: the app received text and binary"
        );
    });
}

/// The `@hono/node-ws` echo over Hono: the same echo, at its route.
#[test]
fn hono_echoes_text_and_binary_both_ways_and_the_app_sees_both() {
    for_each_node("node-ws", "hono-echo", HONO_BLASTFILE, &[], |boot, node| {
        let line = node.version.as_str();
        let mut socket = accepted(boot, "/echo", line);
        echo_both_ways(&mut socket, line);
        assert_eq!(
            boot.json("/received"),
            json!(["text", "binary", "binary"]),
            "{line}: the app received text and binary"
        );
    });
}

/// A client that drops its TCP connection with no close frame: the app's `close`
/// is `1001` (the facade sends the scheduler's code, never `1006`), and the view
/// keeps serving on the same process.
#[test]
fn ws_a_dropped_client_reaches_the_app_as_1001_and_the_view_keeps_serving() {
    for_each_node("node-ws", "ws-drop", WS_BLASTFILE, &[], |boot, node| {
        drop_leg(boot, node, "/");
    });
}

#[test]
fn hono_a_dropped_client_reaches_the_app_as_1001_and_the_view_keeps_serving() {
    for_each_node("node-ws", "hono-drop", HONO_BLASTFILE, &[], |boot, node| {
        drop_leg(boot, node, "/echo");
    });
}

fn drop_leg(boot: &Boot, node: &NodeUnderTest, path: &str) {
    let line = node.version.as_str();
    let mut socket = accepted(boot, path, line);
    socket.send_text("before the drop").unwrap();
    assert_eq!(
        socket.next().unwrap(),
        Msg::Text("before the drop".into()),
        "{line}"
    );
    let pid = boot.get("/pid").body;
    drop(socket);
    // The app's close event, bounded: `[1001]` exactly, so a `1006` would fail it.
    boot.await_json("/closes", &json!([1001]));
    let after = boot.get("/pid");
    assert_eq!(after.status, 200, "{line}: {}", boot.log());
    assert_eq!(after.body, pid, "{line}: the view kept its process");
}

/// The app ends its own accepted socket (`ws.terminate()`): the client is closed
/// `1001` (going away), and the view keeps serving on the same process.
#[test]
fn ws_an_app_ended_socket_closes_1001_and_the_view_keeps_serving() {
    for_each_node(
        "node-ws",
        "ws-terminate",
        WS_BLASTFILE,
        &[],
        |boot, node| {
            let line = node.version.as_str();
            let pid = boot.get("/pid").body;
            let mut socket = accepted(boot, "/", line);
            socket.send_text("terminate").unwrap();
            assert_eq!(
                socket.expect_close().unwrap(),
                1001,
                "{line}: `ws.terminate()` closes the client 1001 (going away)"
            );
            let after = boot.get("/pid");
            assert_eq!(after.status, 200, "{line}: {}", boot.log());
            assert_eq!(after.body, pid, "{line}: the view kept its process");
        },
    );
}
