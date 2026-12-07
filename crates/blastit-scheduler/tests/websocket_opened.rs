//! `WS_OPENED` (ADR-0018 point 8): a socket is logged open, and its `request` line
//! reports `101`, only once http says the client has its `101`. A `WS_DISCONNECT`
//! before that is a failed upgrade, logged with no status, and an out-of-order
//! `WS_OPENED` is a fault like any other.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod common;

use blastit_events::Outcome;
use blastit_frame::{Ctl, Frame, RespHead, WsOutput};
use common::{Options, Script, World, head, settle};

/// A Node view's Blastfile, as the websocket tests use it.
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

fn close(code: u16) -> Frame {
    Frame::WsSend(WsOutput::Close {
        code,
        reason: String::new(),
    })
}

/// A Node view that accepts its upgrade, and answers the socket's close with `DONE`.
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

/// The client's upgrade on stream 1 of `/chat`.
async fn connect(world: &mut World) {
    let frame = Frame::WsConnect {
        head: head("GET", "/chat"),
        subprotocols: Vec::new(),
    };
    world.http.send(1, &frame).await;
}

/// The `websocket` lines in the event stream.
fn websocket_lines(world: &World) -> Vec<String> {
    world
        .event_lines()
        .into_iter()
        .filter(|line| line.contains("\"event\":\"websocket\""))
        .collect()
}

/// Whether the view was sent `WS_DISCONNECT` with `code`.
fn view_was_disconnected_with(world: &World, code: u16) -> bool {
    world
        .log
        .lock()
        .expect("log lock")
        .received
        .iter()
        .any(|(_, _, frame)| *frame == Frame::WsDisconnect { code })
}

#[tokio::test(start_paused = true)]
async fn a_socket_is_logged_open_and_its_request_reports_101_only_once_http_confirms_it() {
    let mut world = World::start(node(accepting()));
    connect(&mut world).await;
    assert_eq!(world.http.next_frame(1).await, accept());
    // Accepted, but http has not said the `101` went out: nothing is logged yet.
    assert!(websocket_lines(&world).is_empty(), "open before WS_OPENED");
    world.http.send(1, &Frame::WsOpened).await;
    world.until(|w| !websocket_lines(w).is_empty()).await;
    let line = websocket_lines(&world).remove(0);
    assert!(line.contains("\"path\":\"/chat\""), "{line}");
    // The socket is still open, so its `request` line waits for the close.
    assert!(
        world.event_by_path("/chat").is_none(),
        "request before close"
    );
    world
        .http
        .send(1, &Frame::WsDisconnect { code: 1000 })
        .await;
    world.until(|w| w.event_by_path("/chat").is_some()).await;
    let info = world.event_by_path("/chat").expect("the closed socket");
    assert_eq!(info.status(), 101, "the confirmed socket reports 101");
    assert_eq!(info.outcome(), Outcome::Ok);
}

#[tokio::test(start_paused = true)]
async fn a_socket_http_never_confirmed_is_a_failed_upgrade_logged_with_no_status() {
    let mut world = World::start(node(accepting()));
    connect(&mut world).await;
    assert_eq!(world.http.next_frame(1).await, accept());
    // http could not write the `101`: it closes the socket and never sends WS_OPENED.
    world
        .http
        .send(1, &Frame::WsDisconnect { code: 1011 })
        .await;
    world.until(|w| w.event_by_path("/chat").is_some()).await;
    let info = world
        .event_by_path("/chat")
        .expect("the failed upgrade is logged");
    assert_eq!(
        info.status(),
        0,
        "a 101 that was never written is not logged as 101"
    );
    assert_eq!(info.outcome(), Outcome::ClientGone);
    assert!(
        websocket_lines(&world).is_empty(),
        "a socket never open has no open line"
    );
    assert!(
        view_was_disconnected_with(&world, 1011),
        "the view learns 1011"
    );
}

#[tokio::test(start_paused = true)]
async fn a_second_ws_opened_is_a_fault_that_closes_the_socket_1011_and_recycles_the_view() {
    let mut world = World::start(node(accepting()));
    connect(&mut world).await;
    assert_eq!(world.http.next_frame(1).await, accept());
    world.http.send(1, &Frame::WsOpened).await;
    world.until(|w| !websocket_lines(w).is_empty()).await;
    world.http.send(1, &Frame::WsOpened).await;
    assert_eq!(world.http.next_frame(1).await, close(1011));
    world
        .until(|w| !w.log.lock().expect("log lock").closed.is_empty())
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_ws_opened_before_the_accept_faults_the_handshake() {
    let mut world = World::start(node(Script::Ws {
        on_connect: Vec::new(),
        raw_on_connect: Vec::new(),
        on_recv: Vec::new(),
        on_disconnect: Vec::new(),
        done_on_disconnect: true,
        gate: None,
        on_gate: Vec::new(),
    }));
    connect(&mut world).await;
    world.http.send(1, &Frame::WsOpened).await;
    let frames = world.http.response(1).await;
    assert!(
        matches!(
            frames.first(),
            Some(Frame::RespHead(RespHead { status: 502, .. }))
        ),
        "{frames:?}"
    );
    assert!(websocket_lines(&world).is_empty(), "no socket opened");
}

/// A socket the view accepted, whose `WS_OPENED` has not come, when a drain begins:
/// it is ended `1001` like an open one, and the drain returns once http reports its
/// disconnect. The `WS_OPENED` http sends after the close is dropped, not a fault.
#[tokio::test(start_paused = true)]
async fn a_drain_ends_a_socket_still_waiting_for_its_ws_opened_and_returns_after_its_disconnect() {
    let mut world = World::start(node(accepting()));
    connect(&mut world).await;
    assert_eq!(world.http.next_frame(1).await, accept());

    world.ctl_send(Ctl::Drain);
    assert_eq!(
        world.http.next_frame(1).await,
        Frame::WsSend(WsOutput::Close {
            code: 1001,
            reason: "blastit: server shutting down".to_string(),
        }),
        "the accepting socket is closed 1001"
    );
    // The socket is logged at once, when the drain ends it: status 0 and the drain's
    // outcome (`ok`), never 101, even though http has not yet confirmed the `101`.
    world.until(|w| w.event_by_path("/chat").is_some()).await;
    let logged = world
        .event_by_path("/chat")
        .expect("the drained socket is logged");
    assert_eq!(
        logged.status(),
        0,
        "a socket ended before WS_OPENED is logged with no status"
    );
    assert_eq!(logged.outcome(), Outcome::Ok, "the drain's own outcome");
    world
        .until(|w| {
            w.log
                .lock()
                .expect("log lock")
                .received
                .iter()
                .any(|(_, _, frame)| *frame == Frame::WsDisconnect { code: 1001 })
        })
        .await;

    // http wrote the `101` and then the close; its `WS_OPENED` is dropped, and its
    // disconnect is what the drain waits for.
    world.http.send(1, &Frame::WsOpened).await;
    world
        .http
        .send(1, &Frame::WsDisconnect { code: 1001 })
        .await;
    world
        .finish()
        .await
        .expect("a drained scheduler returns once http has reported the socket");
}

/// (a) The view closes while the socket is still accepting: its close goes to http at
/// once, and the `101` http writes after it still opens the socket in the log.
#[tokio::test(start_paused = true)]
async fn a_view_close_before_ws_opened_still_logs_the_socket_open_and_its_101() {
    let script = Script::Ws {
        on_connect: vec![accept(), close(1000)],
        raw_on_connect: Vec::new(),
        on_recv: Vec::new(),
        on_disconnect: Vec::new(),
        done_on_disconnect: true,
        gate: None,
        on_gate: Vec::new(),
    };
    let mut world = World::start(node(script));
    connect(&mut world).await;
    assert_eq!(world.http.next_frame(1).await, accept());
    assert_eq!(world.http.next_frame(1).await, close(1000));
    assert!(websocket_lines(&world).is_empty(), "open before WS_OPENED");
    // The `101` is on the wire, so http says so, although the view has closed.
    world.http.send(1, &Frame::WsOpened).await;
    world.until(|w| websocket_lines(w).len() == 1).await;
    assert!(
        world.event_by_path("/chat").is_none(),
        "no request line before the close"
    );
    // The client answers the close: the view learns it, and the one request reports 101.
    world
        .http
        .send(1, &Frame::WsDisconnect { code: 1000 })
        .await;
    world.until(|w| w.event_by_path("/chat").is_some()).await;
    let info = world.event_by_path("/chat").expect("the closed socket");
    assert_eq!(info.status(), 101, "the confirmed socket reports 101");
    assert_eq!(info.outcome(), Outcome::Ok);
    assert!(
        view_was_disconnected_with(&world, 1000),
        "the view learns the client's close"
    );
    assert_eq!(websocket_lines(&world).len(), 1, "still one open line");
}

/// (b) A `WS_OPENED` after http's `WS_DISCONNECT` (a failed upgrade) is ignored: the
/// stream already ended with its outcome, so it is not a fault that rewrites that
/// outcome, nor a close sent back to http, and the request is logged once.
#[tokio::test(start_paused = true)]
async fn a_ws_opened_after_a_failed_upgrade_is_dropped_and_its_outcome_is_not_rewritten() {
    let mut world = World::start(node(accepting()));
    connect(&mut world).await;
    assert_eq!(world.http.next_frame(1).await, accept());
    world
        .http
        .send(1, &Frame::WsDisconnect { code: 1011 })
        .await;
    world.http.send(1, &Frame::WsOpened).await;
    world.until(|w| w.event_by_path("/chat").is_some()).await;
    settle().await;
    let logged: Vec<_> = world
        .requests()
        .into_iter()
        .filter(|info| info.path() == "/chat")
        .collect();
    assert_eq!(
        logged.len(),
        1,
        "the failed upgrade is logged once, never doubled"
    );
    assert_eq!(logged[0].status(), 0, "never 101");
    assert_eq!(
        logged[0].outcome(),
        Outcome::ClientGone,
        "a late WS_OPENED does not rewrite the outcome the disconnect gave it"
    );
    assert!(
        websocket_lines(&world).is_empty(),
        "a failed upgrade opens nothing"
    );
    assert!(
        view_was_disconnected_with(&world, 1011),
        "the view learns 1011"
    );
    assert!(
        !world.http.has_frame(1),
        "no close is sent back to http for an ended stream"
    );
}

/// The view faults a socket that is still accepting (a second `WS_ACCEPT`): the
/// socket is closed `1011` and logged at once with no status and the fault's outcome.
/// A `WS_OPENED` that comes later is dropped, and never makes the socket `101`.
#[tokio::test(start_paused = true)]
async fn a_socket_faulted_while_accepting_is_logged_with_no_status_and_its_fault_outcome() {
    let script = Script::Ws {
        on_connect: vec![accept(), accept()],
        raw_on_connect: Vec::new(),
        on_recv: Vec::new(),
        on_disconnect: Vec::new(),
        done_on_disconnect: true,
        gate: None,
        on_gate: Vec::new(),
    };
    let mut world = World::start(node(script));
    connect(&mut world).await;
    assert_eq!(world.http.next_frame(1).await, accept());
    assert_eq!(world.http.next_frame(1).await, close(1011));
    world.until(|w| w.event_by_path("/chat").is_some()).await;
    let logged = world
        .event_by_path("/chat")
        .expect("the faulted socket is logged");
    assert_eq!(logged.status(), 0, "no 101 was confirmed");
    assert_eq!(logged.outcome(), Outcome::ViewDied, "the fault's outcome");
    world.http.send(1, &Frame::WsOpened).await;
    settle().await;
    assert!(
        websocket_lines(&world).is_empty(),
        "a faulted socket opens nothing"
    );
    let count = world
        .requests()
        .iter()
        .filter(|info| info.path() == "/chat")
        .count();
    assert_eq!(count, 1, "logged once");
}

/// (c) A `WS_OPENED` on a plain request, not a websocket, is a fault: the request is
/// answered `502` and the view recycled, without a panic.
#[tokio::test(start_paused = true)]
async fn a_ws_opened_on_a_plain_request_is_a_fault_that_answers_502() {
    let mut world = World::start(Options::new().script(0, Script::Raw { frames: Vec::new() }));
    world.http.send_request(1, head("GET", "/"), b"").await;
    world.http.send(1, &Frame::WsOpened).await;
    let frames = world.http.response(1).await;
    assert!(
        matches!(
            frames.first(),
            Some(Frame::RespHead(RespHead { status: 502, .. }))
        ),
        "{frames:?}"
    );
    assert!(
        websocket_lines(&world).is_empty(),
        "a plain request opens no socket"
    );
}
