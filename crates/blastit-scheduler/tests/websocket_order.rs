//! Websocket order, admission and faults, over real frames (ADR-0018 point 8):
//! a refusal is final, the accept's headers are checked, a close frees its
//! stream cleanly, admission does not wait for a worker, and every frame out of
//! order is a `1011` or a `502` with the view recycled.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod common;

use std::sync::Arc;

use blastit_frame::{Frame, RespHead, TypeCode, WsMessage, WsOutput};
use common::{Options, Script, World, get, head, resp_head, settle};
use tokio::sync::Semaphore;

const PEER: &str = "203.0.113.7:41234";

/// A Node view that takes every path.
const NODE: &str =
    "entrypoint node \"handler.mjs\"\n\nview app \"/*\" {\n  body raw unvalidated\n}\n";

/// A Node view for `/chat` and a second route, `/page`, that holds its requests.
const TWO_ROUTES: &str = "entrypoint node \"handler.mjs\"\n\nview chat \"/chat\" {\n  body raw unvalidated\n}\n\nview page \"/page\" {\n  body raw unvalidated\n}\n";

/// A Node view whose only method is `POST`.
const POST_ONLY: &str =
    "entrypoint node \"handler.mjs\"\n\nview chat POST \"/chat\" {\n  body raw unvalidated\n}\n";

/// A websocket view that sends `on_connect` on `WS_CONNECT` and nothing else.
fn ws(on_connect: Vec<Frame>) -> Script {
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

fn accept_with(headers: Vec<(Vec<u8>, Vec<u8>)>) -> Frame {
    Frame::WsAccept {
        subprotocol: String::new(),
        headers,
    }
}

fn close(code: u16) -> Frame {
    Frame::WsSend(WsOutput::Close {
        code,
        reason: String::new(),
    })
}

fn text(message: &str) -> Frame {
    Frame::WsRecv(WsMessage::Text(message.to_string()))
}

/// The client's upgrade on stream `stream`, offering `offered`.
async fn connect(world: &mut World, stream: u32, offered: &[&str]) {
    let subprotocols = offered.iter().map(|name| name.to_string()).collect();
    let frame = Frame::WsConnect {
        head: head("GET", "/chat"),
        subprotocols,
    };
    world.http.send(stream, &frame).await;
}

fn status_of(frames: &[Frame]) -> Option<u16> {
    match frames.first() {
        Some(Frame::RespHead(RespHead { status, .. })) => Some(*status),
        _ => None,
    }
}

/// The payload of a `WS_ACCEPT` built by hand, for a frame the codec would not
/// encode: a `string32` subprotocol, then a `u16` count of `string32` pairs.
fn accept_payload(subprotocol: &str, headers: &[(&str, &str)]) -> Vec<u8> {
    fn string32(out: &mut Vec<u8>, text: &str) {
        out.extend((text.len() as u32).to_le_bytes());
        out.extend(text.as_bytes());
    }
    let mut out = Vec::new();
    string32(&mut out, subprotocol);
    out.extend((headers.len() as u16).to_le_bytes());
    for (name, value) in headers {
        string32(&mut out, name);
        string32(&mut out, value);
    }
    out
}

/// Whether route `route`'s view was sent `wanted`.
fn view_got(world: &World, route: usize, wanted: &Frame) -> bool {
    world
        .log
        .lock()
        .expect("log lock")
        .received
        .iter()
        .any(|(seen, _, frame)| *seen == route && frame == wanted)
}

/// Two routes on a budget of two workers: `/chat` is the websocket view, and
/// `/page` holds every request until `holds` grants it.
fn two_routes(chat: Script, holds: &Arc<Semaphore>) -> Options {
    let mut options = Options::new().blastfile(TWO_ROUTES).script(0, chat).script(
        1,
        Script::Hold {
            body: Vec::new(),
            gate: holds.clone(),
        },
    );
    options.cfg.max_workers = 2;
    options
}

#[tokio::test(start_paused = true)]
async fn a_close_with_a_message_still_queued_frees_its_stream_without_dispatching() {
    let holds = Arc::new(Semaphore::new(0));
    let gate = Arc::new(Semaphore::new(0));
    let chat = Script::Ws {
        on_connect: vec![accept("")],
        raw_on_connect: Vec::new(),
        on_recv: Vec::new(),
        on_disconnect: Vec::new(),
        done_on_disconnect: true,
        gate: Some((gate.clone(), 1)),
        on_gate: vec![close(1000)],
    };
    let mut world = World::start(two_routes(chat, &holds));
    connect(&mut world, 1, &[]).await;
    assert_eq!(world.http.next_frame(1).await, accept(""));
    world.http.send(1, &Frame::WsOpened).await;
    get(&mut world, 2, PEER, "/page").await;
    get(&mut world, 3, PEER, "/page").await;
    world.http.send(1, &text("queued")).await;
    settle().await;
    // The view closes while the message waits for a slot that never comes yet.
    gate.add_permits(1);
    assert_eq!(world.http.next_frame(1).await, close(1000));
    // Now the held requests answer, and the budget is free.
    holds.add_permits(2);
    world
        .until(|w| w.requests().iter().filter(|r| r.path() == "/page").count() == 2)
        .await;
    let heads = world
        .log
        .lock()
        .expect("log lock")
        .received
        .iter()
        .filter(|(route, _, frame)| *route == 0 && matches!(frame, Frame::ReqHead(_)))
        .count();
    assert_eq!(heads, 0, "the websocket was given a REQ_HEAD");
    world
        .http
        .send(1, &Frame::WsDisconnect { code: 1000 })
        .await;
    world
        .until(|w| w.requests().iter().any(|r| r.path() == "/chat"))
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_message_is_admitted_while_every_worker_is_busy() {
    let holds = Arc::new(Semaphore::new(0));
    let mut world = World::start(two_routes(ws(vec![accept("")]), &holds));
    connect(&mut world, 1, &[]).await;
    assert_eq!(world.http.next_frame(1).await, accept(""));
    world.http.send(1, &Frame::WsOpened).await;
    get(&mut world, 2, PEER, "/page").await;
    get(&mut world, 3, PEER, "/page").await;
    settle().await;
    world.http.send(1, &text("busy")).await;
    let wanted = text("busy");
    world.until(move |w| view_got(w, 0, &wanted)).await;
    holds.add_permits(2);
}

#[tokio::test(start_paused = true)]
async fn a_refusal_followed_by_an_accept_never_reaches_http() {
    let script = ws(vec![resp_head(403, 0), Frame::RespEnd, accept("")]);
    let mut world = World::start(node(script));
    connect(&mut world, 1, &[]).await;
    let frames = world.http.response(1).await;
    assert_eq!(status_of(&frames), Some(403), "{frames:?}");
    settle().await;
    assert!(
        !world.http.has_frame(1),
        "a WS_ACCEPT after a refusal reached http"
    );
}

#[tokio::test(start_paused = true)]
async fn a_success_head_before_the_accept_faults_as_502_and_the_accept_never_reaches_http() {
    let script = ws(vec![resp_head(200, 0), accept("")]);
    let mut world = World::start(node(script));
    connect(&mut world, 1, &[]).await;
    let frames = world.http.response(1).await;
    assert_eq!(status_of(&frames), Some(502), "{frames:?}");
    settle().await;
    assert!(
        !world.http.has_frame(1),
        "a WS_ACCEPT after a fault reached http"
    );
}

#[tokio::test(start_paused = true)]
async fn an_accept_header_with_a_line_break_faults_as_502() {
    // The codec refuses to encode a line break, so the view writes its payload raw.
    let script = Script::Ws {
        on_connect: Vec::new(),
        raw_on_connect: vec![(
            TypeCode::WsAccept.code(),
            accept_payload("", &[("x-app", "a\r\nSet-Cookie: x")]),
        )],
        on_recv: Vec::new(),
        on_disconnect: Vec::new(),
        done_on_disconnect: true,
        gate: None,
        on_gate: Vec::new(),
    };
    let mut world = World::start(node(script));
    connect(&mut world, 1, &[]).await;
    let frames = world.http.response(1).await;
    assert_eq!(status_of(&frames), Some(502), "{frames:?}");
}

#[tokio::test(start_paused = true)]
async fn an_accept_with_a_sec_websocket_header_faults_as_502() {
    let script = Script::Ws {
        on_connect: Vec::new(),
        raw_on_connect: vec![(
            TypeCode::WsAccept.code(),
            accept_payload("", &[("Sec-WebSocket-Accept", "x")]),
        )],
        on_recv: Vec::new(),
        on_disconnect: Vec::new(),
        done_on_disconnect: true,
        gate: None,
        on_gate: Vec::new(),
    };
    let mut world = World::start(node(script));
    connect(&mut world, 1, &[]).await;
    let frames = world.http.response(1).await;
    assert_eq!(status_of(&frames), Some(502), "{frames:?}");
}

#[tokio::test(start_paused = true)]
async fn a_hand_built_accept_with_an_ordinary_header_reaches_http() {
    // The control for the test above: the hand-built payload is valid, so a
    // refusal there is the codec's check and not a malformed payload.
    let script = Script::Ws {
        on_connect: Vec::new(),
        raw_on_connect: vec![(
            TypeCode::WsAccept.code(),
            accept_payload("", &[("x-app", "y")]),
        )],
        on_recv: Vec::new(),
        on_disconnect: Vec::new(),
        done_on_disconnect: true,
        gate: None,
        on_gate: Vec::new(),
    };
    let mut world = World::start(node(script));
    connect(&mut world, 1, &[]).await;
    let wanted = accept_with(vec![(b"x-app".to_vec(), b"y".to_vec())]);
    assert_eq!(world.http.next_frame(1).await, wanted);
}

#[tokio::test(start_paused = true)]
async fn a_message_after_ws_disconnect_faults_1011_and_the_view_is_recycled() {
    let script = Script::Ws {
        on_connect: vec![accept("")],
        raw_on_connect: Vec::new(),
        on_recv: Vec::new(),
        on_disconnect: Vec::new(),
        done_on_disconnect: false,
        gate: None,
        on_gate: Vec::new(),
    };
    let mut world = World::start(node(script));
    connect(&mut world, 1, &[]).await;
    assert_eq!(world.http.next_frame(1).await, accept(""));
    world.http.send(1, &Frame::WsOpened).await;
    world
        .http
        .send(1, &Frame::WsDisconnect { code: 1000 })
        .await;
    world.http.send(1, &text("late")).await;
    assert_eq!(world.http.next_frame(1).await, close(1011));
    world
        .until(|w| !w.log.lock().expect("log lock").closed.is_empty())
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_websocket_frame_on_a_plain_request_faults_the_request_as_502() {
    let mut world = World::start(node(ws(Vec::new())));
    get(&mut world, 1, PEER, "/chat").await;
    settle().await;
    world.http.send(1, &text("oops")).await;
    let frames = world.http.response(1).await;
    assert_eq!(status_of(&frames), Some(502), "{frames:?}");
}

/// A message of `len` bytes, as a view sends it.
fn bytes_message(len: usize) -> Frame {
    Frame::WsSend(WsOutput::Message(WsMessage::Bytes(vec![7; len])))
}

/// 600 KiB: one message fits http's first window of 1 MiB, and two do not.
const BIG: usize = 600 * 1024;

#[tokio::test(start_paused = true)]
async fn a_view_that_floods_ws_send_without_window_is_cut_1013_and_the_scheduler_keeps_serving() {
    // The second 600 KiB message is past the 1 MiB http granted: it is not sent, the
    // socket closes 1013, and the scheduler answers the next request all the same.
    let holds = Arc::new(Semaphore::new(0));
    let frames = vec![accept(""), bytes_message(BIG), bytes_message(BIG)];
    let mut world = World::start(two_routes(ws(frames), &holds));
    connect(&mut world, 1, &[]).await;
    assert_eq!(world.http.next_frame(1).await, accept(""));
    world.http.send(1, &Frame::WsOpened).await;
    assert_eq!(world.http.next_frame(1).await, bytes_message(BIG));
    let cut = world.http.next_frame(1).await;
    assert!(
        matches!(cut, Frame::WsSend(WsOutput::Close { code: 1013, .. })),
        "a flood was not cut 1013: {cut:?}"
    );
    world
        .until(|w| view_got(w, 0, &Frame::WsDisconnect { code: 1013 }))
        .await;
    get(&mut world, 2, PEER, "/page").await;
    holds.add_permits(1);
    world
        .until(|w| w.requests().iter().any(|r| r.path() == "/page"))
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_window_from_http_pays_for_a_message_that_follows() {
    // After the first 600 KiB, 434 KiB of credit is left: the next 600 KiB message is
    // paid for only once http grants the window that the first one used.
    let script = Script::Ws {
        on_connect: vec![accept(""), bytes_message(BIG)],
        raw_on_connect: Vec::new(),
        on_recv: vec![bytes_message(BIG)],
        on_disconnect: Vec::new(),
        done_on_disconnect: true,
        gate: None,
        on_gate: Vec::new(),
    };
    let mut world = World::start(node(script));
    connect(&mut world, 1, &[]).await;
    assert_eq!(world.http.next_frame(1).await, accept(""));
    world.http.send(1, &Frame::WsOpened).await;
    assert_eq!(world.http.next_frame(1).await, bytes_message(BIG));
    world
        .http
        .send(1, &Frame::Window { bytes: BIG as u32 })
        .await;
    world.http.send(1, &text("go")).await;
    assert_eq!(world.http.next_frame(1).await, bytes_message(BIG));
}

#[tokio::test(start_paused = true)]
async fn a_response_body_before_the_accept_faults_the_upgrade_as_502() {
    let script = ws(vec![Frame::RespBody(b"x".to_vec()), accept("")]);
    let mut world = World::start(node(script));
    connect(&mut world, 1, &[]).await;
    let frames = world.http.response(1).await;
    assert_eq!(status_of(&frames), Some(502), "{frames:?}");
    settle().await;
    assert!(
        !world.http.has_frame(1),
        "a WS_ACCEPT after a fault reached http"
    );
}

#[tokio::test(start_paused = true)]
async fn an_upgrade_to_a_method_the_route_does_not_take_is_405() {
    let mut world = World::start(Options::new().blastfile(POST_ONLY));
    connect(&mut world, 1, &[]).await;
    let frames = world.http.response(1).await;
    assert_eq!(status_of(&frames), Some(405), "{frames:?}");
}

#[tokio::test(start_paused = true)]
async fn an_allowed_message_from_the_view_reaches_http() {
    let script = Script::Ws {
        on_connect: vec![accept("")],
        raw_on_connect: Vec::new(),
        on_recv: vec![Frame::WsSend(WsOutput::Message(WsMessage::Text(
            "pong".to_string(),
        )))],
        on_disconnect: Vec::new(),
        done_on_disconnect: true,
        gate: None,
        on_gate: Vec::new(),
    };
    let mut world = World::start(node(script));
    connect(&mut world, 1, &[]).await;
    assert_eq!(world.http.next_frame(1).await, accept(""));
    world.http.send(1, &Frame::WsOpened).await;
    world.http.send(1, &text("ping")).await;
    let pong = Frame::WsSend(WsOutput::Message(WsMessage::Text("pong".to_string())));
    assert_eq!(world.http.next_frame(1).await, pong);
}

#[tokio::test(start_paused = true)]
async fn a_response_frame_on_an_open_socket_closes_1011_and_recycles_the_view() {
    let script = Script::Ws {
        on_connect: vec![accept("")],
        raw_on_connect: Vec::new(),
        on_recv: vec![resp_head(200, 0)],
        on_disconnect: Vec::new(),
        done_on_disconnect: true,
        gate: None,
        on_gate: Vec::new(),
    };
    let mut world = World::start(node(script));
    connect(&mut world, 1, &[]).await;
    assert_eq!(world.http.next_frame(1).await, accept(""));
    world.http.send(1, &Frame::WsOpened).await;
    world.http.send(1, &text("x")).await;
    assert_eq!(world.http.next_frame(1).await, close(1011));
    world
        .until(|w| !w.log.lock().expect("log lock").closed.is_empty())
        .await;
}

#[tokio::test(start_paused = true)]
async fn an_upgrade_frame_from_the_view_on_an_open_socket_closes_1011() {
    let upgrade = Frame::WsConnect {
        head: head("GET", "/x"),
        subprotocols: Vec::new(),
    };
    let script = Script::Ws {
        on_connect: vec![accept("")],
        raw_on_connect: Vec::new(),
        on_recv: vec![upgrade],
        on_disconnect: Vec::new(),
        done_on_disconnect: true,
        gate: None,
        on_gate: Vec::new(),
    };
    let mut world = World::start(node(script));
    connect(&mut world, 1, &[]).await;
    assert_eq!(world.http.next_frame(1).await, accept(""));
    world.http.send(1, &Frame::WsOpened).await;
    world.http.send(1, &text("x")).await;
    assert_eq!(world.http.next_frame(1).await, close(1011));
}

#[tokio::test(start_paused = true)]
async fn a_disconnect_before_the_accept_is_a_502() {
    let mut world = World::start(node(ws(Vec::new())));
    connect(&mut world, 1, &[]).await;
    world
        .http
        .send(1, &Frame::WsDisconnect { code: 1000 })
        .await;
    let frames = world.http.response(1).await;
    assert_eq!(status_of(&frames), Some(502), "{frames:?}");
}

/// A client that cancels while the view's refusal is in flight: the view gets `CANCEL`,
/// which it takes for a stream it has forgotten, and never the `WS_DISCONNECT` a fault is.
#[tokio::test(start_paused = true)]
async fn a_client_cancel_during_a_refusal_sends_cancel_not_ws_disconnect() {
    let mut world = World::start(node(ws(vec![resp_head(401, 0)])));
    connect(&mut world, 1, &[]).await;
    assert_eq!(status_of(&[world.http.next_frame(1).await]), Some(401));
    world.http.send(1, &Frame::Cancel).await;
    world.until(|w| view_got(w, 0, &Frame::Cancel)).await;
    settle().await;
    assert!(
        !view_got(&world, 0, &Frame::WsDisconnect { code: 1013 }),
        "a refusal in flight got WS_DISCONNECT on a client cancel"
    );
}

/// The control: a client cancel on an accepted socket still ends it with `WS_DISCONNECT 1013`.
#[tokio::test(start_paused = true)]
async fn a_client_cancel_on_an_accepted_socket_still_sends_ws_disconnect_1013() {
    let mut world = World::start(node(ws(vec![accept("")])));
    connect(&mut world, 1, &[]).await;
    assert_eq!(world.http.next_frame(1).await, accept(""));
    world.http.send(1, &Frame::WsOpened).await;
    world.http.send(1, &Frame::Cancel).await;
    world
        .until(|w| view_got(w, 0, &Frame::WsDisconnect { code: 1013 }))
        .await;
    settle().await;
    assert!(
        !view_got(&world, 0, &Frame::Cancel),
        "an accepted socket got CANCEL on a client cancel"
    );
}

/// A `Blastfile` with one Node view that takes every path.
fn node(script: Script) -> Options {
    Options::new().blastfile(NODE).script(0, script)
}
