//! The websocket in-flight limit over real `http.chan` and `view.chan` frames
//! (ADR-0018 point 8, #470): a socket hands its view at most `WS_VIEW_INFLIGHT`
//! messages before the view acknowledges one with a `WINDOW`. A flood therefore
//! never parks its whole backlog inside the view, and a request queued behind it
//! is served after those few messages, not after all of them.
//!
//! Each acknowledgement is one `WINDOW` from the view, and it grants http nothing:
//! http was granted its window at admission, so the grants http counts are exactly
//! one per admitted message.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use blastit_frame::{Frame, WS_INBOUND_MESSAGES, WS_VIEW_INFLIGHT, WsMessage, WsOutput};
use common::{Options, Script, World, get, head, settle};
use tokio::sync::Semaphore;

/// A Node view that takes every path, as a `ws` server does.
const NODE: &str =
    "entrypoint node \"handler.mjs\"\n\nview app \"/*\" {\n  body raw unvalidated\n}\n";

const PEER: &str = "203.0.113.7:41234";

/// The reason a `1013` close carries (`TRY_AGAIN_REASON`).
const BUSY_REASON: &str = "blastit: view busy, try again";

/// The credit of one message of these tests (`m00` .. `m19`): what each
/// acknowledgement carries.
const MESSAGE_CREDIT: u32 = 3;

/// Six seconds of CPU, which is past the test's five-second debt cap.
const SIX_SECONDS: u64 = 6_000_000_000;

/// A socket's view: it accepts the upgrade, and sends `on_recv` for each message.
/// With a `gate`, each permit makes it acknowledge one message; without one, it
/// never acknowledges.
fn socket_view(gate: Option<Arc<Semaphore>>, on_recv: Vec<Frame>) -> Script {
    let (gate, on_gate) = match gate {
        Some(gate) => (
            Some((gate, 1)),
            vec![Frame::Window {
                bytes: MESSAGE_CREDIT,
            }],
        ),
        None => (None, Vec::new()),
    };
    Script::Ws {
        on_connect: vec![accept()],
        raw_on_connect: Vec::new(),
        on_recv,
        on_disconnect: Vec::new(),
        done_on_disconnect: true,
        gate,
        on_gate,
    }
}

/// The one-view Node `Blastfile`, with fair queuing if `fair`. With the default
/// budget the view's per-view thread cap is above one, so a `GET` reaches the view
/// while the socket is open.
fn options(script: Script, fair: bool) -> Options {
    let options = Options::new().blastfile(NODE).script(0, script);
    if fair { options.fair_queued() } else { options }
}

fn accept() -> Frame {
    Frame::WsAccept {
        subprotocol: String::new(),
        headers: Vec::new(),
    }
}

fn message(body: &str) -> Frame {
    Frame::WsRecv(WsMessage::Text(body.to_string()))
}

fn reply(body: &str) -> Frame {
    Frame::WsSend(WsOutput::Message(WsMessage::Text(body.to_string())))
}

fn busy_close() -> Frame {
    Frame::WsSend(WsOutput::Close {
        code: 1013,
        reason: BUSY_REASON.to_string(),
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

/// The bodies of the `WS_RECV` the view was sent, in arrival order.
fn recv_bodies(world: &World) -> Vec<String> {
    let log = world.log.lock().expect("log lock");
    log.received
        .iter()
        .filter_map(|(_, _, frame)| match frame {
            Frame::WsRecv(WsMessage::Text(text)) => Some(text.clone()),
            _ => None,
        })
        .collect()
}

/// How many `WS_RECV` the view had been sent before its first `REQ_HEAD`, once one
/// has arrived.
fn recvs_before_head(world: &World) -> Option<usize> {
    let log = world.log.lock().expect("log lock");
    let mut recvs = 0;
    for (_, _, frame) in &log.received {
        match frame {
            Frame::WsRecv(_) => recvs += 1,
            Frame::ReqHead(_) => return Some(recvs),
            _ => {}
        }
    }
    None
}

/// Whether the view was sent exactly `wanted`.
fn view_got(world: &World, wanted: &Frame) -> bool {
    world
        .log
        .lock()
        .expect("log lock")
        .received
        .iter()
        .any(|(_, _, frame)| frame == wanted)
}

/// How many `WINDOW` grants http was sent for `stream`, once the client has read them.
fn grants_for(world: &mut World, stream: u32) -> usize {
    world.http.poll();
    world
        .http
        .grants
        .iter()
        .filter(|(seen, _)| *seen == stream)
        .count()
}

/// Twenty messages from one socket, then a plain `GET` on the same route: the
/// `GET` reaches the view after the in-flight messages and not after all twenty,
/// and every message then arrives in order as the view acknowledges them.
async fn flood_then_get(fair: bool) {
    let gate = Arc::new(Semaphore::new(0));
    let mut world = World::start(options(socket_view(Some(gate.clone()), Vec::new()), fair));
    connect(&mut world, 1).await;
    assert_eq!(world.http.next_frame(1).await, accept());
    world.http.send(1, &Frame::WsOpened).await;

    for index in 0..20 {
        world.http.send(1, &message(&format!("m{index:02}"))).await;
    }
    settle().await;
    assert_eq!(
        recv_bodies(&world).len(),
        WS_VIEW_INFLIGHT,
        "more messages than the in-flight limit reached an unacknowledging view"
    );
    assert_eq!(
        grants_for(&mut world, 1),
        WS_VIEW_INFLIGHT,
        "http was granted for messages the view never took"
    );

    get(&mut world, 2, PEER, "/chat").await;
    world.until(|w| recvs_before_head(w).is_some()).await;
    assert_eq!(
        recvs_before_head(&world),
        Some(WS_VIEW_INFLIGHT),
        "the GET waited behind more than the in-flight messages"
    );

    // Each acknowledgement admits one more parked message, and no more.
    gate.add_permits(20 - WS_VIEW_INFLIGHT);
    world.until(|w| recv_bodies(w).len() == 20).await;
    let expected: Vec<String> = (0..20).map(|index| format!("m{index:02}")).collect();
    assert_eq!(
        recv_bodies(&world),
        expected,
        "the messages arrived out of order"
    );

    // One grant per admitted message, and none for the twenty-odd acknowledgements.
    settle().await;
    assert_eq!(
        grants_for(&mut world, 1),
        20,
        "the view's acknowledgements added to http's credit"
    );
}

#[tokio::test(start_paused = true)]
async fn a_flood_is_admitted_a_few_at_a_time_and_a_get_is_not_held_behind_it_fair() {
    flood_then_get(true).await;
}

#[tokio::test(start_paused = true)]
async fn a_flood_is_admitted_a_few_at_a_time_and_a_get_is_not_held_behind_it_fifo() {
    flood_then_get(false).await;
}

#[tokio::test(start_paused = true)]
async fn a_view_that_never_acks_holds_its_in_flight_messages_and_the_socket_closes_1013_past_the_backlog()
 {
    let mut world = World::start(options(socket_view(None, Vec::new()), true));
    connect(&mut world, 1).await;
    assert_eq!(world.http.next_frame(1).await, accept());
    world.http.send(1, &Frame::WsOpened).await;

    // The in-flight messages reach the view, and the rest park in the scheduler
    // up to the backlog limit: nothing is closed before it.
    for index in 0..(WS_INBOUND_MESSAGES + WS_VIEW_INFLIGHT) {
        world.http.send(1, &message(&format!("m{index}"))).await;
    }
    settle().await;
    assert_eq!(
        recv_bodies(&world).len(),
        WS_VIEW_INFLIGHT,
        "more messages than the in-flight limit reached a view that never acks"
    );
    assert!(
        !world.http.has_frame(1),
        "a parked socket was closed before its backlog was full"
    );

    // One more finds the backlog full: the socket is closed 1013, and its view told.
    world.http.send(1, &message("over")).await;
    assert_eq!(world.http.next_frame(1).await, busy_close());
    world
        .until(|w| view_got(w, &Frame::WsDisconnect { code: 1013 }))
        .await;
    assert_eq!(recv_bodies(&world).len(), WS_VIEW_INFLIGHT);
}

#[tokio::test(start_paused = true)]
async fn a_flood_parked_at_its_limit_is_closed_1013_at_the_debt_floor_while_a_request_waits() {
    // Each message costs six seconds of CPU, charged when the socket sends its
    // reply, so the first reply takes the socket's flow to the -5 s floor.
    let on_recv = vec![
        Frame::Cost {
            cpu_ns: SIX_SECONDS,
        },
        reply("ok"),
    ];
    // One worker makes the view's per-view thread cap one, and the open socket's
    // request fills that cap, so the GET waits for the view. Its queue entry is what
    // the contention check counts.
    let mut world = World::start(options(socket_view(None, on_recv), true).one_worker());
    connect(&mut world, 1).await;
    assert_eq!(world.http.next_frame(1).await, accept());
    world.http.send(1, &Frame::WsOpened).await;

    // Four messages are in flight, and the fifth parks outside the queue. A view's
    // CPU is charged only up to the wall time the scheduler saw, so each message
    // waits six seconds before it is sent, and its reply charges those six seconds
    // after its admission: the flow ends at the floor, which a later admission's
    // quantum would lift.
    for index in 0..5 {
        world.advance(Duration::from_secs(6)).await;
        world.http.send(1, &message(&format!("m{index}"))).await;
        settle().await;
    }
    for _ in 0..WS_VIEW_INFLIGHT {
        assert_eq!(world.http.next_frame(1).await, reply("ok"));
    }
    assert!(
        !world.http.has_frame(1),
        "the flood was closed before a request waited"
    );

    // A request now waits behind the parked flood, and the flood is at its floor.
    get(&mut world, 2, PEER, "/chat").await;
    assert_eq!(world.http.next_frame(1).await, busy_close());
    assert!(
        !view_got(&world, &message("m4")),
        "the parked message reached the view after it was cut"
    );
}
