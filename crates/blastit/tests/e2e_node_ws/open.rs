#![allow(clippy::unwrap_used, clippy::expect_used)]
//! An open websocket is visible while it is open (ADR-0018 point 8), and its
//! `request` event reports `101` once, at its close, through the real `blastit dev`.
//!
//! The `websocket` event is written when http has put the client's `101` on the
//! wire, before any `request` event for the socket. The socket is logged once more,
//! as its `request` event, when it closes, with the `101` it was answered. A failed
//! upgrade writes neither (not covered here: its stalled write needs a `101` larger
//! than the socket buffers; tracked in #600).

use std::time::Duration;

use crate::node_boot::{Boot, NodeUnderTest, for_each_node, for_each_node_env};
use crate::ws_wire::{Msg, Socket, upgrade};

/// The `ws` echo entry, served on every path.
const WS_BLASTFILE: &str = "app \"ws\"\n\nentrypoint node \"ws-echo.mjs\"\n\nview site \"/*\" {}\n";
/// How long the log may take to show an event.
const AWAIT: Duration = Duration::from_secs(30);

/// The JSON member that marks the socket's open event.
const OPEN_EVENT: &str = "\"event\":\"websocket\"";
/// The JSON member that marks a `request` event answered `101`.
const SWITCHED: &str = "\"status\":101";

/// The JSON log's lines that contain `needle`, in order.
fn lines_with(boot: &Boot, needle: &str) -> Vec<String> {
    boot.log()
        .lines()
        .filter(|line| line.contains(needle))
        .map(str::to_owned)
        .collect()
}

/// Upgrades `/` and asserts the `101`: the socket is open for the test to use.
fn open_socket(boot: &Boot, line: &str) -> Socket {
    let (answer, socket) = upgrade(boot.port, "/", &[])
        .unwrap_or_else(|err| panic!("{line}: upgrade /: {err}\n{}", boot.log()));
    assert_eq!(
        answer.status,
        101,
        "{line}: {}\n{}",
        answer.head,
        boot.log()
    );
    socket.expect("a 101 carries the open socket")
}

#[test]
fn an_open_websocket_is_logged_while_open_and_its_101_request_comes_once_at_close() {
    for_each_node("node-ws", "ws-open", WS_BLASTFILE, &[], |boot, node| {
        open_and_close(boot, node);
    });
}

/// The human log says the same: the socket is `open` while it is, and the close line
/// reads `101`.
#[test]
fn the_pretty_log_shows_an_open_socket_and_then_its_101() {
    const PRETTY: &[(&str, &str)] = &[("BLASTIT_LOG_FORMAT", "pretty")];
    for_each_node_env(
        "node-ws",
        "ws-open-pretty",
        WS_BLASTFILE,
        &[],
        PRETTY,
        |boot, node| {
            let line = node.version.as_str();
            let mut socket = open_socket(boot, line);
            // The upgrade is of `/`: the open line reads `WS` as its method.
            boot.await_log("WS / → site  open", AWAIT, line);
            let open = lines_with(boot, "→ site  open");
            assert!(
                open.iter().all(|text| !text.contains("GET")),
                "{line}: the open line must not read GET:\n{}",
                boot.log()
            );
            socket.send(0x8, &1000u16.to_be_bytes()).unwrap();
            boot.await_log("→ site  101", AWAIT, line);
        },
    );
}

fn open_and_close(boot: &Boot, node: &NodeUnderTest) {
    let line = node.version.as_str();
    let mut socket = open_socket(boot, line);
    // Open: the socket is logged, and no `request` event for it exists yet.
    boot.await_log(OPEN_EVENT, AWAIT, line);
    assert!(
        lines_with(boot, SWITCHED).is_empty(),
        "{line}: a socket still open has no request event:\n{}",
        boot.log()
    );
    // The socket is really open: the echo answers while the log shows it open.
    socket.send_text("still open").unwrap();
    assert_eq!(
        socket.next().unwrap(),
        Msg::Text("still open".into()),
        "{line}"
    );
    // The client closes; the socket's one request event reports its `101`.
    socket.send(0x8, &1000u16.to_be_bytes()).unwrap();
    boot.await_log(SWITCHED, AWAIT, line);
    assert_eq!(
        lines_with(boot, SWITCHED).len(),
        1,
        "{line}: one request event, with the 101:\n{}",
        boot.log()
    );
    assert_eq!(
        lines_with(boot, OPEN_EVENT).len(),
        1,
        "{line}: one websocket event:\n{}",
        boot.log()
    );
}
