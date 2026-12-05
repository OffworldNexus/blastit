#![allow(clippy::unwrap_used, clippy::expect_used)]
//! The websocket heartbeat of a Node view through the real `blastit dev` (ADR-0018
//! point 8, Heartbeat), over a real TCP socket. The app is the standard `ws`
//! heartbeat: it pings every client each interval, and calls `ws.terminate()` on a
//! client whose pong to the previous ping never came.
//!
//! * A client that answers its pings stays connected past several intervals, and
//!   the socket still serves afterwards.
//! * A client that stops answering is closed `1001` (going away), and the server
//!   shuts the TCP connection once its 5 s close wait is over.
//! * An oversize ping from the app is a fault: `ws` refuses a ping over 125 bytes
//!   before it writes anything, so the handler throws. The client is closed `1011`,
//!   the view is recycled, and the next connection is served. No leg sees `1003` for
//!   a ping.
//!
//! The production boot is not run here: a production boot needs uid 0, and it is
//! run by `make e2e-root`.
//!
//! Story: "WebSocket heartbeat" (TESTING_PLAN.md; validated on #365, lands via PR #377).

use std::time::{Duration, Instant};

use crate::node_boot::{Boot, NodeUnderTest, for_each_node};
use crate::ws_wire::{Msg, Socket, open_accepted};

/// The `ws` heartbeat, at a 250 ms interval. A ping over 125 bytes is the one
/// request that makes the app throw.
const HEARTBEAT: &str = r#"import { WebSocketServer } from "ws";

const INTERVAL_MS = 250;
const wss = new WebSocketServer({ noServer: true });

wss.on("connection", (ws) => {
  ws.isAlive = true;
  ws.on("pong", () => {
    ws.isAlive = true;
  });
  ws.on("message", (data, binary) => {
    if (data.toString() === "boom") ws.ping(Buffer.alloc(200));
    else ws.send(data, { binary });
  });
  const beat = setInterval(() => {
    if (!ws.isAlive) {
      ws.terminate();
      return;
    }
    ws.isAlive = false;
    ws.ping();
  }, INTERVAL_MS);
  ws.on("close", () => clearInterval(beat));
});

export function upgrade(req, socket, head) {
  wss.handleUpgrade(req, socket, head, (ws) => wss.emit("connection", ws, req));
}

export default function handler(req, res) {
  res.end("alive");
}
"#;

/// The app's entry, served on every path, with its `upgrade` export.
const BLASTFILE: &str =
    "app \"heartbeat\"\n\nentrypoint node \"heartbeat.mjs\"\n\nview site \"/*\" {}\n";

/// Upgrades `/` on the boot and returns the open socket.
fn connect(boot: &Boot, line: &str) -> Socket {
    open_accepted(boot.port, "/", &[])
        .unwrap_or_else(|err| panic!("{line}: upgrade /: {err}\n{}", boot.log()))
}

/// Runs `body` on every Node under test, against the heartbeat app.
fn each_node(test: &str, body: impl Fn(&Boot, &NodeUnderTest)) {
    for_each_node(
        "node-ws",
        test,
        BLASTFILE,
        &[("heartbeat.mjs", HEARTBEAT)],
        body,
    );
}

#[test]
fn ws_heartbeat_keeps_a_client_that_answers_its_pings_connected() {
    each_node("heartbeat-answers", |boot, node| {
        let line = node.version.as_str();
        let mut socket = connect(boot, line);
        // Ten or so intervals of pings, each answered. Only pings may arrive meanwhile.
        socket
            .answer_pings_for(Duration::from_millis(2500))
            .unwrap_or_else(|err| {
                panic!(
                    "{line}: the answering client was closed while its pings were answered: {err}\n{}",
                    boot.log()
                )
            });
        socket
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        socket.send_text("still here").unwrap();
        assert_eq!(
            socket.next_answering().unwrap(),
            Msg::Text("still here".into()),
            "{line}: the connection still serves after its pings\n{}",
            boot.log()
        );
    });
}

#[test]
fn ws_heartbeat_closes_a_client_that_stops_answering_with_1001() {
    each_node("heartbeat-silent", |boot, node| {
        let line = node.version.as_str();
        let mut socket = connect(boot, line);
        socket
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        // `next` answers no ping: the heartbeat finds no pong and terminates.
        let code = match socket.next() {
            Ok(Msg::Close(code, _)) => code,
            other => panic!(
                "{line}: expected the heartbeat's close, got {other:?}\n{}",
                boot.log()
            ),
        };
        assert_eq!(
            code,
            1001,
            "{line}: a missed pong closes 1001 (going away)\n{}",
            boot.log()
        );
        // The client never answers the close, so the server shuts the TCP connection
        // once its 5 s close wait is over.
        let closed = Instant::now();
        socket
            .wait_for_eof(Duration::from_secs(12))
            .unwrap_or_else(|err| panic!("{line}: {err}\n{}", boot.log()));
        let waited = closed.elapsed();
        assert!(
            waited >= Duration::from_secs(3) && waited < Duration::from_secs(10),
            "{line}: the connection closed after {waited:?}, not after the 5 s close wait\n{}",
            boot.log()
        );
    });
}

#[test]
fn ws_an_oversize_ping_from_the_app_closes_1011_and_the_view_is_recycled() {
    each_node("heartbeat-oversize", |boot, node| {
        let line = node.version.as_str();
        let mut socket = connect(boot, line);
        socket
            .set_read_timeout(Some(Duration::from_secs(15)))
            .unwrap();
        socket.send_text("boom").unwrap();
        match socket.next_answering() {
            Ok(Msg::Close(1011, _)) => {}
            other => panic!(
                "{line}: an oversize ping: expected a 1011 close, got {other:?}\n{}",
                boot.log()
            ),
        }
        // The view is recycled: a fresh connection is served.
        let mut fresh = connect(boot, line);
        fresh
            .set_read_timeout(Some(Duration::from_secs(15)))
            .unwrap();
        fresh.send_text("again").unwrap();
        assert_eq!(
            fresh.next_answering().unwrap(),
            Msg::Text("again".into()),
            "{line}: the next connection is served\n{}",
            boot.log()
        );
    });
}
