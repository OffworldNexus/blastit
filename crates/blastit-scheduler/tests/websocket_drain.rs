//! The drain of open websockets over real `http.chan` and `view.chan` frames
//! (ADR-0018 point 8: `SIGTERM` sends `1001`). A drain ends every open socket
//! with close `1001` to http and `WS_DISCONNECT 1001` to its view. The scheduler
//! returns only after http has reported each socket's disconnect, so the close
//! reaches the client before the process exits. A drain with no socket open
//! returns at once, as it always did.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use blastit_frame::{Ctl, Frame, WsOutput};
use common::{Options, Script, World, head, settle};
use tokio::sync::Semaphore;

/// A Node view's Blastfile: `entrypoint node` is what makes its views take
/// upgrades, and nothing else is declared.
const NODE: &str =
    "entrypoint node \"handler.mjs\"\n\nview app \"/*\" {\n  body raw unvalidated\n}\n";

fn node(script: Script) -> Options {
    Options::new().blastfile(NODE).script(0, script)
}

fn accept() -> Frame {
    Frame::WsAccept {
        subprotocol: String::new(),
        headers: Vec::new(),
    }
}

/// A view that accepts every upgrade, and answers the view's `WS_DISCONNECT`
/// with `DONE`, as a real view does.
fn accepting() -> Script {
    Script::Ws {
        on_connect: vec![accept()],
        raw_on_connect: Vec::new(),
        on_recv: Vec::new(),
        on_disconnect: Vec::new(),
        done_on_disconnect: true,
        gate: None,
        on_gate: Vec::new(),
    }
}

/// The client's upgrade on `stream`, and the view's accept.
async fn connect(world: &mut World, stream: u32) {
    let frame = Frame::WsConnect {
        head: head("GET", "/chat"),
        subprotocols: Vec::new(),
    };
    world.http.send(stream, &frame).await;
    assert_eq!(world.http.next_frame(stream).await, accept());
}

fn is_close_1001(frame: &Frame) -> bool {
    matches!(frame, Frame::WsSend(WsOutput::Close { code: 1001, .. }))
}

/// How many `WS_DISCONNECT 1001` the view has been sent.
fn view_disconnects_1001(world: &World) -> usize {
    world
        .log
        .lock()
        .expect("log lock")
        .received
        .iter()
        .filter(|(_, _, frame)| *frame == Frame::WsDisconnect { code: 1001 })
        .count()
}

#[tokio::test(start_paused = true)]
async fn a_drain_ends_every_open_socket_1001_and_tells_its_view() {
    let mut world = World::start(node(accepting()));
    connect(&mut world, 1).await;
    connect(&mut world, 3).await;

    world.ctl_send(Ctl::Drain);
    assert!(
        is_close_1001(&world.http.next_frame(1).await),
        "socket 1 is closed 1001"
    );
    assert!(
        is_close_1001(&world.http.next_frame(3).await),
        "socket 3 is closed 1001"
    );
    world.until(|w| view_disconnects_1001(w) == 2).await;

    // http reports each socket's disconnect once its close is written.
    world
        .http
        .send(1, &Frame::WsDisconnect { code: 1001 })
        .await;
    world
        .http
        .send(3, &Frame::WsDisconnect { code: 1001 })
        .await;
    world
        .finish()
        .await
        .expect("a drained scheduler returns once http has reported both sockets");
}

#[tokio::test(start_paused = true)]
async fn a_drain_does_not_return_before_http_reports_the_socket_closed() {
    let mut world = World::start(node(accepting()));
    connect(&mut world, 1).await;

    world.ctl_send(Ctl::Drain);
    assert!(
        is_close_1001(&world.http.next_frame(1).await),
        "the socket is closed 1001"
    );
    // http has the close but has not reported its disconnect: the scheduler stays.
    let returned = tokio::select! {
        result = world.finish() => Some(result),
        () = tokio::time::sleep(Duration::from_secs(1)) => None,
    };
    assert!(
        returned.is_none(),
        "the scheduler returned before http reported the 1001 disconnect"
    );
}

#[tokio::test(start_paused = true)]
async fn a_socket_accepted_after_the_drain_began_is_closed_1001_too() {
    // The view holds its accept until the test opens the gate, so the socket is
    // still upgrading when the drain starts.
    let gate = Arc::new(Semaphore::new(0));
    let script = Script::Ws {
        on_connect: Vec::new(),
        raw_on_connect: Vec::new(),
        on_recv: Vec::new(),
        on_disconnect: Vec::new(),
        done_on_disconnect: true,
        gate: Some((gate.clone(), 1)),
        on_gate: vec![accept()],
    };
    let mut world = World::start(node(script));
    world
        .http
        .send(
            1,
            &Frame::WsConnect {
                head: head("GET", "/chat"),
                subprotocols: Vec::new(),
            },
        )
        .await;
    settle().await;

    world.ctl_send(Ctl::Drain);
    settle().await;
    gate.add_permits(1);

    assert_eq!(world.http.next_frame(1).await, accept());
    assert!(
        is_close_1001(&world.http.next_frame(1).await),
        "a socket accepted during the drain is closed 1001"
    );
    world.until(|w| view_disconnects_1001(w) == 1).await;
    world
        .http
        .send(1, &Frame::WsDisconnect { code: 1001 })
        .await;
    world
        .finish()
        .await
        .expect("a drained scheduler returns once http has reported the socket");
}

#[tokio::test(start_paused = true)]
async fn a_drain_with_no_socket_open_returns_at_once() {
    let mut world = World::start(Options::new());
    world.ctl_send(Ctl::Drain);
    world
        .finish()
        .await
        .expect("a drain with no websocket open returns as it always did");
}
