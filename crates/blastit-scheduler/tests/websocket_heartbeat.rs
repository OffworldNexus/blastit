//! The websocket heartbeat over real `http.chan` and `view.chan` frames (ADR-0018
//! point 8, Heartbeat). A view's ping goes to `http` after the accept, and a
//! client's pong reaches the view as `WS_RECV` kind `4` only through the same
//! admission a message takes: it waits for the view, it is granted window back,
//! and it is never a message. A pong that arrives after the view closed is dropped.
//!
//! Story: "WebSocket heartbeat" (TESTING_PLAN.md; validated on #365, lands via PR #377).

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod common;

use blastit_frame::{Frame, RespHead, TypeCode, WsMessage, WsOutput};
use common::{Options, Script, World, head, settle};

/// A Node view that takes every path, as a `ws` server does.
const NODE: &str =
    "entrypoint node \"handler.mjs\"\n\nview app \"/*\" {\n  body raw unvalidated\n}\n";

/// A websocket view: `on_connect` on `WS_CONNECT`, `on_recv` for each message, and
/// `on_disconnect` before its `DONE`.
fn socket(on_connect: Vec<Frame>, on_recv: Vec<Frame>) -> Script {
    Script::Ws {
        on_connect,
        raw_on_connect: Vec::new(),
        on_recv,
        on_disconnect: Vec::new(),
        done_on_disconnect: true,
        gate: None,
        on_gate: Vec::new(),
    }
}

fn options(script: Script) -> Options {
    Options::new().blastfile(NODE).script(0, script)
}

fn accept() -> Frame {
    Frame::WsAccept {
        subprotocol: String::new(),
        headers: Vec::new(),
    }
}

fn ping(data: &[u8]) -> Frame {
    Frame::WsSend(WsOutput::Ping(data.to_vec()))
}

fn pong(data: &[u8]) -> Frame {
    Frame::WsPong(data.to_vec())
}

fn text(body: &str) -> Frame {
    Frame::WsRecv(WsMessage::Text(body.to_string()))
}

fn close(code: u16) -> Frame {
    Frame::WsSend(WsOutput::Close {
        code,
        reason: String::new(),
    })
}

/// The client's upgrade on stream `stream`, to `/chat`.
async fn connect(world: &mut World, stream: u32) {
    let frame = Frame::WsConnect {
        head: head("GET", "/chat"),
        subprotocols: Vec::new(),
    };
    world.http.send(stream, &frame).await;
}

fn status_of(frames: &[Frame]) -> Option<u16> {
    match frames.first() {
        Some(Frame::RespHead(RespHead { status, .. })) => Some(*status),
        _ => None,
    }
}

/// Whether the view was sent a frame that `matches`.
fn view_received(world: &World, matches: impl Fn(&Frame) -> bool) -> bool {
    world
        .log
        .lock()
        .expect("log lock")
        .received
        .iter()
        .any(|(_, _, frame)| matches(frame))
}

/// The websocket frames the view was sent, in arrival order.
fn view_inbound(world: &World) -> Vec<Frame> {
    world
        .log
        .lock()
        .expect("log lock")
        .received
        .iter()
        .map(|(_, _, frame)| frame.clone())
        .filter(|frame| matches!(frame, Frame::WsRecv(_) | Frame::WsPong(_)))
        .collect()
}

#[tokio::test(start_paused = true)]
async fn a_pong_is_admitted_to_the_view_as_a_pong_and_never_as_a_message() {
    let mut world = World::start(options(socket(vec![accept()], Vec::new())));
    connect(&mut world, 1).await;
    assert_eq!(world.http.next_frame(1).await, accept());
    world.http.send(1, &Frame::WsOpened).await;

    world.http.send(1, &pong(b"beat")).await;
    world
        .until(|w| view_received(w, |frame| *frame == pong(b"beat")))
        .await;
    assert!(
        !view_received(&world, |frame| matches!(frame, Frame::WsRecv(_))),
        "a pong reached the view as a message"
    );
}

#[tokio::test(start_paused = true)]
async fn a_pong_stays_in_order_behind_the_message_sent_before_it() {
    let mut world = World::start(options(socket(vec![accept()], Vec::new())));
    connect(&mut world, 1).await;
    assert_eq!(world.http.next_frame(1).await, accept());
    world.http.send(1, &Frame::WsOpened).await;

    world.http.send(1, &text("hi")).await;
    world.http.send(1, &pong(b"beat")).await;
    world
        .until(|w| view_received(w, |frame| *frame == pong(b"beat")))
        .await;
    assert_eq!(view_inbound(&world), vec![text("hi"), pong(b"beat")]);
}

#[tokio::test(start_paused = true)]
async fn a_pong_after_the_view_closed_is_dropped_and_the_socket_keeps_serving() {
    // The view closes on the first message; the client's late pong must not reach it.
    let mut world = World::start(options(socket(vec![accept()], vec![close(1000)])));
    connect(&mut world, 1).await;
    assert_eq!(world.http.next_frame(1).await, accept());
    world.http.send(1, &Frame::WsOpened).await;
    world.http.send(1, &text("bye")).await;
    assert_eq!(world.http.next_frame(1).await, close(1000));

    world.http.send(1, &pong(b"late")).await;
    settle().await;
    assert!(
        !view_received(&world, |frame| matches!(frame, Frame::WsPong(_))),
        "a pong after the view's close reached the view"
    );
    world
        .http
        .send(1, &Frame::WsDisconnect { code: 1000 })
        .await;
    world
        .until(|w| view_received(w, |frame| *frame == Frame::WsDisconnect { code: 1000 }))
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_ping_from_the_view_reaches_http_once_the_socket_is_open() {
    let mut world = World::start(options(socket(vec![accept()], vec![ping(b"beat")])));
    connect(&mut world, 1).await;
    assert_eq!(world.http.next_frame(1).await, accept());
    world.http.send(1, &Frame::WsOpened).await;

    world.http.send(1, &text("go")).await;
    assert_eq!(world.http.next_frame(1).await, ping(b"beat"));
}

#[tokio::test(start_paused = true)]
async fn a_ping_before_the_accept_faults_the_upgrade_as_a_message_does() {
    let mut world = World::start(options(socket(vec![ping(b"early")], Vec::new())));
    connect(&mut world, 1).await;
    let frames = world.http.response(1).await;
    assert_eq!(status_of(&frames), Some(502), "{frames:?}");
}

#[tokio::test(start_paused = true)]
async fn a_ping_over_125_bytes_from_the_view_faults_the_socket_1011_and_recycles_the_view() {
    // The codec refuses an oversize ping on both ends, so the view writes its
    // payload raw: kind `3` (ping), `data bytes32` of 126 bytes.
    let mut data = vec![3_u8];
    data.extend_from_slice(&126_u32.to_le_bytes());
    data.extend(vec![7_u8; 126]);
    let script = Script::Ws {
        on_connect: vec![accept()],
        raw_on_connect: vec![(TypeCode::WsSend.code(), data)],
        on_recv: Vec::new(),
        on_disconnect: Vec::new(),
        done_on_disconnect: true,
        gate: None,
        on_gate: Vec::new(),
    };
    let mut world = World::start(options(script));
    connect(&mut world, 1).await;
    assert_eq!(world.http.next_frame(1).await, accept());
    world.http.send(1, &Frame::WsOpened).await;
    assert_eq!(world.http.next_frame(1).await, close(1011));
    world
        .until(|w| !w.log.lock().expect("log lock").closed.is_empty())
        .await;
}
