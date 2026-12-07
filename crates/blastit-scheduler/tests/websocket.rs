//! Websocket streams through the scheduler, over real `http.chan` and
//! `view.chan` frames (ADR-0018 point 8): routing and `501`, the accept, the
//! `WS_*` order and its `1011` fault, the subprotocol check, and the
//! `WS_DISCONNECT` finality.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod common;

use blastit_frame::{Frame, RespHead, WsMessage, WsOutput};
use common::{Options, Script, World, head, settle};

/// A Node view's Blastfile: `entrypoint node` is what makes its views take
/// upgrades, and nothing else is declared.
const NODE: &str =
    "entrypoint node \"handler.mjs\"\n\nview app \"/*\" {\n  body raw unvalidated\n}\n";

fn node(script: Script) -> Options {
    Options::new().blastfile(NODE).script(0, script)
}

/// A Node view that answers `WS_CONNECT` with `on_connect` and nothing else.
fn connecting(on_connect: Vec<Frame>) -> Script {
    Script::Ws {
        on_connect,
        raw_on_connect: Vec::new(),
        on_recv: Vec::new(),
        on_disconnect: Vec::new(),
        done_on_disconnect: true,
        gate: None,
        on_gate: Vec::new(),
    }
}

fn accept(subprotocol: &str) -> Frame {
    Frame::WsAccept {
        subprotocol: subprotocol.to_string(),
        headers: Vec::new(),
    }
}

fn close(code: u16) -> Frame {
    Frame::WsSend(WsOutput::Close {
        code,
        reason: String::new(),
    })
}

/// The client's upgrade on stream `stream`, offering `offered` subprotocols.
async fn connect(world: &mut World, stream: u32, offered: &[&str]) {
    let subprotocols = offered.iter().map(|name| name.to_string()).collect();
    let frame = Frame::WsConnect {
        head: head("GET", "/chat"),
        subprotocols,
    };
    world.http.send(stream, &frame).await;
}

fn is_status(frames: &[Frame], status: u16) -> bool {
    matches!(frames.first(), Some(Frame::RespHead(RespHead { status: got, .. })) if *got == status)
}

#[tokio::test(start_paused = true)]
async fn an_upgrade_to_a_wsgi_view_is_refused_with_501() {
    let mut world = World::start(Options::new());
    connect(&mut world, 1, &[]).await;
    let frames = world.http.response(1).await;
    assert!(is_status(&frames, 501), "{frames:?}");
}

#[tokio::test(start_paused = true)]
async fn a_node_views_accept_reaches_http_and_the_view_gets_ws_connect() {
    let mut world = World::start(node(connecting(vec![accept("chat")])));
    connect(&mut world, 1, &["chat"]).await;
    assert_eq!(world.http.next_frame(1).await, accept("chat"));
    let connected = world
        .log
        .lock()
        .expect("log lock")
        .received
        .iter()
        .any(|(_, _, frame)| matches!(frame, Frame::WsConnect { .. }));
    assert!(connected, "the view never received WS_CONNECT");
}

#[tokio::test(start_paused = true)]
async fn an_accept_for_an_unoffered_subprotocol_faults_before_the_handshake() {
    let mut world = World::start(node(connecting(vec![accept("evil")])));
    connect(&mut world, 1, &["chat"]).await;
    let frames = world.http.response(1).await;
    assert!(is_status(&frames, 502), "{frames:?}");
}

#[tokio::test(start_paused = true)]
async fn a_second_accept_closes_the_socket_1011_and_recycles_the_view() {
    let mut world = World::start(node(connecting(vec![accept(""), accept("")])));
    connect(&mut world, 1, &[]).await;
    assert_eq!(world.http.next_frame(1).await, accept(""));
    assert_eq!(world.http.next_frame(1).await, close(1011));
    world
        .until(|w| !w.log.lock().expect("log lock").closed.is_empty())
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_ws_recv_before_the_accept_faults_the_handshake() {
    let mut world = World::start(node(connecting(Vec::new())));
    connect(&mut world, 1, &[]).await;
    let early = Frame::WsRecv(WsMessage::Text("early".to_string()));
    world.http.send(1, &early).await;
    let frames = world.http.response(1).await;
    assert!(is_status(&frames, 502), "{frames:?}");
}

#[tokio::test(start_paused = true)]
async fn a_request_end_on_an_accepted_socket_faults_it_1011() {
    let mut world = World::start(node(connecting(vec![accept("")])));
    connect(&mut world, 1, &[]).await;
    assert_eq!(world.http.next_frame(1).await, accept(""));
    world.http.send(1, &Frame::ReqEnd).await;
    assert_eq!(world.http.next_frame(1).await, close(1011));
}

#[tokio::test(start_paused = true)]
async fn an_oversized_outbound_message_faults_the_socket_and_the_view_is_recycled() {
    let big = Frame::WsSend(WsOutput::Message(WsMessage::Bytes(vec![7; 2 << 20])));
    let mut world = World::start(node(connecting(vec![accept(""), big])));
    connect(&mut world, 1, &[]).await;
    assert_eq!(world.http.next_frame(1).await, accept(""));
    assert_eq!(world.http.next_frame(1).await, close(1011));
    world
        .until(|w| !w.log.lock().expect("log lock").closed.is_empty())
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_ws_send_after_ws_disconnect_is_dropped() {
    let late = Frame::WsSend(WsOutput::Message(WsMessage::Text("late".to_string())));
    let script = Script::Ws {
        on_connect: vec![accept("")],
        raw_on_connect: Vec::new(),
        on_recv: Vec::new(),
        on_disconnect: vec![late],
        done_on_disconnect: true,
        gate: None,
        on_gate: Vec::new(),
    };
    let mut world = World::start(node(script));
    connect(&mut world, 1, &[]).await;
    assert_eq!(world.http.next_frame(1).await, accept(""));
    world
        .http
        .send(1, &Frame::WsDisconnect { code: 1000 })
        .await;
    // The view's `DONE` is what ends the stream, and its event follows it.
    world.until(|w| !w.requests().is_empty()).await;
    settle().await;
    assert!(
        !world.http.has_frame(1),
        "a WS_SEND after WS_DISCONNECT reached http"
    );
}

#[tokio::test(start_paused = true)]
async fn an_accept_header_with_a_control_byte_faults_before_the_accept_reaches_http() {
    // A `WS_ACCEPT` payload written by hand, since the codec will not encode one:
    // an empty subprotocol, then one header `X-A` whose value holds `0x01`.
    let mut payload = vec![0, 0, 0, 0, 1, 0];
    payload.extend([3, 0, 0, 0]);
    payload.extend(b"X-A");
    payload.extend([3, 0, 0, 0]);
    payload.extend([b'a', 1, b'b']);
    let script = Script::Ws {
        on_connect: Vec::new(),
        raw_on_connect: vec![(0x0F, payload)],
        on_recv: Vec::new(),
        on_disconnect: Vec::new(),
        done_on_disconnect: true,
        gate: None,
        on_gate: Vec::new(),
    };
    let mut world = World::start(node(script));
    connect(&mut world, 1, &[]).await;
    let frames = world.http.response(1).await;
    assert!(is_status(&frames, 502), "{frames:?}");
}

#[tokio::test(start_paused = true)]
async fn a_flood_of_empty_messages_is_admitted_and_the_scheduler_stays_up() {
    // The view acknowledges each message as it takes it (an empty message's credit is
    // one byte), so the flood is admitted at the view's pace. This test sends one
    // message per ack, so it proves the flood keeps flowing through acks; the burst
    // the view can hold before the first ack is websocket_inflight.rs's.
    let script = Script::Ws {
        on_connect: vec![accept("")],
        raw_on_connect: Vec::new(),
        on_recv: vec![Frame::Window { bytes: 1 }],
        on_disconnect: Vec::new(),
        done_on_disconnect: true,
        gate: None,
        on_gate: Vec::new(),
    };
    let mut world = World::start(node(script));
    connect(&mut world, 1, &[]).await;
    assert_eq!(world.http.next_frame(1).await, accept(""));
    world.http.send(1, &Frame::WsOpened).await;
    for sent in 1..=300usize {
        world
            .http
            .send(1, &Frame::WsRecv(WsMessage::Bytes(Vec::new())))
            .await;
        // The next message is sent once the view has taken this one.
        world
            .until(move |w| {
                w.log
                    .lock()
                    .expect("log lock")
                    .received
                    .iter()
                    .filter(|(_, _, frame)| matches!(frame, Frame::WsRecv(_)))
                    .count()
                    == sent
            })
            .await;
    }
    world
        .http
        .send(1, &Frame::WsDisconnect { code: 1000 })
        .await;
    world
        .until(|w| {
            w.log
                .lock()
                .expect("log lock")
                .received
                .iter()
                .any(|(_, _, frame)| matches!(frame, Frame::WsDisconnect { code: 1000 }))
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_ws_recv_after_the_accept_reaches_the_view() {
    let mut world = World::start(node(connecting(vec![accept("")])));
    connect(&mut world, 1, &[]).await;
    assert_eq!(world.http.next_frame(1).await, accept(""));
    world.http.send(1, &Frame::WsOpened).await;
    let message = Frame::WsRecv(WsMessage::Text("hi".to_string()));
    world.http.send(1, &message).await;
    world
        .until(move |w| {
            w.log
                .lock()
                .expect("log lock")
                .received
                .iter()
                .any(|(_, _, frame)| *frame == message)
        })
        .await;
}
