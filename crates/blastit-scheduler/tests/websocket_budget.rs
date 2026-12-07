//! The websocket budget over real `http.chan` and `view.chan` frames (ADR-0018
//! points 7 and 8): what a socket is charged and when, the close `1013` at the
//! debt cap while a quiet route on the same view answers, a cancelled socket's
//! later CPU, the view's CPU with no request open, and the first request on a
//! cold view, which is charged only what it reports. A close pays its own report,
//! and the view's kernel total stays its unowned budget (ADR-0018 point 7), so a
//! client is never billed for CPU its view spent for nobody.
//!
//! TESTING_PLAN story (`TESTING_PLAN.md` line 98): a socket that burns CPU cannot
//! starve a quiet route on its view.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use blastit_events::{EventKind, UnownedAction};
use blastit_frame::{Frame, RespHead, WsMessage, WsOutput};
use blastit_testkit::{proc, wait};
use common::{Options, Script, ViewProcess, World, get, head, head_from, settle};
use tokio::sync::Semaphore;

/// A Node view's Blastfile: `entrypoint node` is what makes its views take
/// upgrades, and nothing else is declared.
const NODE: &str =
    "entrypoint node \"handler.mjs\"\n\nview app \"/*\" {\n  body raw unvalidated\n}\n";

/// A plain view, for the CPU-with-no-request budget.
const APP: &str = "view app \"/*\" {}\n";

const CLIENT: &str = "198.51.100.1:5000";
const OTHER_CLIENT: &str = "203.0.113.1:5000";
const THIRD_CLIENT: &str = "192.0.2.1:5000";

/// The reason a `1013` close carries (`TRY_AGAIN_REASON`).
const BUSY_REASON: &str = "blastit: view busy, try again";

/// One worker and fair queuing, with one view process: a socket holds that view's
/// only admission slot, so a plain request on the route has to wait for it.
fn socket_options(script: Script) -> Options {
    let mut options = Options::new()
        .blastfile(NODE)
        .script(0, script)
        .one_worker()
        .fair_queued();
    options.cfg.max_view_processes = Some(1);
    options
}

/// A websocket view: it accepts the upgrade, sends `on_recv` for each message and
/// `on_disconnect` before its `DONE`.
fn socket(on_recv: Vec<Frame>, on_disconnect: Vec<Frame>) -> Script {
    Script::Ws {
        on_connect: vec![accept()],
        raw_on_connect: Vec::new(),
        on_recv,
        on_disconnect,
        done_on_disconnect: true,
        gate: None,
        on_gate: Vec::new(),
    }
}

fn accept() -> Frame {
    Frame::WsAccept {
        subprotocol: String::new(),
        headers: Vec::new(),
    }
}

fn busy_close() -> Frame {
    Frame::WsSend(WsOutput::Close {
        code: 1013,
        reason: BUSY_REASON.to_string(),
    })
}

fn text(body: &str) -> WsMessage {
    WsMessage::Text(body.to_string())
}

fn message(body: &str) -> Frame {
    Frame::WsRecv(text(body))
}

fn reply(body: &str) -> Frame {
    Frame::WsSend(WsOutput::Message(text(body)))
}

/// The client's upgrade on stream `stream`, to `/chat`, from `client`.
async fn connect_as(world: &mut World, stream: u32, client: &str) {
    let frame = Frame::WsConnect {
        head: head_from("GET", "/chat", client, None),
        subprotocols: Vec::new(),
    };
    world.http.send(stream, &frame).await;
}

/// The client's upgrade on stream `stream`, to `/chat`.
async fn connect(world: &mut World, stream: u32) {
    let frame = Frame::WsConnect {
        head: head("GET", "/chat"),
        subprotocols: Vec::new(),
    };
    world.http.send(stream, &frame).await;
}

/// Whether the view received a frame that `matches`.
fn received(world: &World, matches: impl Fn(&Frame) -> bool) -> bool {
    world
        .log
        .lock()
        .expect("log lock")
        .received
        .iter()
        .any(|(_, _, frame)| matches(frame))
}

/// The unowned-CPU events the scheduler emitted, in order.
fn unowned_actions(world: &World) -> Vec<UnownedAction> {
    world
        .events
        .lock()
        .expect("events lock")
        .iter()
        .filter_map(|event| match event.kind() {
            EventKind::ProcessUnowned(info) => Some(info.action()),
            _ => None,
        })
        .collect()
}

/// The unowned CPU each `process.unowned` event reports, in order.
fn unowned_ns(world: &World) -> Vec<u64> {
    world
        .events
        .lock()
        .expect("events lock")
        .iter()
        .filter_map(|event| match event.kind() {
            EventKind::ProcessUnowned(info) => Some(info.unowned_ns()),
            _ => None,
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn a_socket_is_charged_the_cpu_before_each_send_and_before_its_done() {
    // 10 ms before its message, 5 ms before its `DONE`: the socket is charged exactly
    // those 15 ms. Its process's kernel total is the view's unowned budget, not the
    // socket's bill, whatever the process has spent.
    let script = socket(
        vec![
            Frame::Cost { cpu_ns: 10_000_000 },
            Frame::WsSend(WsOutput::Message(text("pong"))),
        ],
        vec![Frame::Cost { cpu_ns: 5_000_000 }],
    );
    let mut world = World::start(socket_options(script));
    connect(&mut world, 1).await;
    assert_eq!(world.http.next_frame(1).await, accept());
    world.http.send(1, &Frame::WsOpened).await;
    world.advance(Duration::from_secs(1)).await;
    world.http.send(1, &message("ping")).await;
    assert_eq!(world.http.next_frame(1).await, reply("pong"));
    world
        .http
        .send(1, &Frame::WsDisconnect { code: 1000 })
        .await;
    world.until(|w| w.event_by_path("/chat").is_some()).await;

    assert_eq!(
        world.cost_of("/chat"),
        15_000_000,
        "the streamed CPU was not charged, or the close paid more than it"
    );
}

#[tokio::test(start_paused = true)]
async fn a_socket_that_never_sends_is_charged_nothing_when_it_closes() {
    // The view's process burned its CPU and exited before any request, and the
    // socket never sent a byte. Its whole kernel total is the view's unowned budget
    // (ADR-0018 point 7), so the socket's close, which is also the first request on
    // a cold view, is charged nothing: it is not billed the start-up CPU.
    let mut options = socket_options(socket(Vec::new(), Vec::new()));
    options.view_process = ViewProcess::Burn;
    options.cfg.eager_spawn = true;
    let mut world = World::start(options);
    world
        .until(|w| !w.log.lock().expect("log lock").pids.is_empty())
        .await;
    let pid = world.log.lock().expect("log lock").pids[0].1;
    proc::wait_until_finished(pid, wait::PATIENCE);
    let kernel = blastit_sys::process_cpu(pid)
        .expect("the finished process's CPU")
        .cpu_ns;
    assert!(kernel > 0, "the burning view spent no measurable CPU");

    connect(&mut world, 1).await;
    assert_eq!(world.http.next_frame(1).await, accept());
    world.http.send(1, &Frame::WsOpened).await;
    world
        .http
        .send(1, &Frame::WsDisconnect { code: 1000 })
        .await;
    world.until(|w| w.event_by_path("/chat").is_some()).await;
    assert_eq!(
        world.cost_of("/chat"),
        0,
        "a socket that never sent was charged the view's kernel total at its close"
    );
}

#[tokio::test(start_paused = true)]
async fn a_cost_after_the_cancel_is_ignored_and_the_cpu_burned_after_it_is_billed_to_no_flow() {
    // The view's process idles until it is told to burn. The cancelled socket's
    // view sends 7 ms of CPU before its `DONE`: that is cleanup of a request the
    // client abandoned, so it is ignored. The CPU the view then burns is its unowned
    // budget, never a flow's: the next request on the same view closes with nothing
    // to pay, although the burn is far past zero. (Before the rule, the next request
    // paid the whole burn less what the cancel had paid.)
    let script = Script::WsAndHttp {
        on_recv: Vec::new(),
        on_disconnect: vec![Frame::Cost { cpu_ns: 7_000_000 }],
        body: b"ok".to_vec(),
    };
    let mut options = socket_options(script);
    options.view_process = ViewProcess::BurnWhenTold;
    options.cfg.eager_spawn = true;
    let mut world = World::start(options);
    world
        .until(|w| !w.log.lock().expect("log lock").pids.is_empty())
        .await;
    let pid = world.log.lock().expect("log lock").pids[0].1;

    connect(&mut world, 1).await;
    assert_eq!(world.http.next_frame(1).await, accept());
    world.http.send(1, &Frame::WsOpened).await;
    world.advance(Duration::from_secs(1)).await;
    world.http.send(1, &Frame::Cancel).await;
    world
        .until(|w| {
            received(w, |frame| {
                matches!(frame, Frame::WsDisconnect { code: 1013 })
            })
        })
        .await;
    world.until(|w| w.event_by_path("/chat").is_some()).await;
    settle().await;
    assert!(
        !received(&world, |frame| matches!(frame, Frame::Cancel)),
        "a CANCEL reached the view of a websocket"
    );
    let cancelled = world.cost_of("/chat");

    // The view burns CPU now, after the cancel; the next request closes over it.
    world.tell_to_burn(pid);
    proc::wait_until_finished(pid, wait::PATIENCE);
    let after = blastit_sys::process_cpu(pid)
        .expect("the finished process's CPU")
        .cpu_ns;
    assert!(
        after > 0,
        "the view burned no CPU for the next request to ignore"
    );
    get(&mut world, 2, THIRD_CLIENT, "/second").await;
    world.until(|w| w.event_by_path("/second").is_some()).await;
    assert_eq!(
        cancelled, 0,
        "the cancelled socket was charged for CPU spent after its cancel"
    );
    assert_eq!(
        world.cost_of("/second"),
        0,
        "the next request was charged the view's post-cancel CPU ({after} ns), which is the view's unowned budget"
    );
}

#[tokio::test(start_paused = true)]
async fn a_first_request_on_a_cold_view_is_charged_its_cost_and_its_flow_is_not_cut() {
    // The view's process spent its start-up CPU before any request, well past the
    // 20 ms debt cap set below. That CPU is the view's unowned budget, so the first
    // socket is charged only the 4 ms it reports, its flow stays above the debt floor,
    // and a socket on that flow is served rather than closed `1013`. (Before the
    // rule, the first close paid the whole kernel total and put the flow at the
    // floor.)
    let script = socket(vec![reply("pong")], vec![Frame::Cost { cpu_ns: 4_000_000 }]);
    let mut options = socket_options(script);
    options.view_process = ViewProcess::Burn;
    options.cfg.eager_spawn = true;
    options.cfg.fair.max_debt = Duration::from_millis(20);
    let mut world = World::start(options);
    world
        .until(|w| !w.log.lock().expect("log lock").pids.is_empty())
        .await;
    let pid = world.log.lock().expect("log lock").pids[0].1;
    proc::wait_until_finished(pid, wait::PATIENCE);
    let kernel = blastit_sys::process_cpu(pid)
        .expect("the finished process's CPU")
        .cpu_ns;
    assert!(
        kernel > 20_000_000,
        "the cold view burned {kernel} ns, not well past the 20 ms debt cap"
    );

    // The first request: a socket that streams 4 ms, and closes 30 ms in.
    connect(&mut world, 1).await;
    assert_eq!(world.http.next_frame(1).await, accept());
    world.http.send(1, &Frame::WsOpened).await;
    world.advance(Duration::from_millis(30)).await;
    world
        .http
        .send(1, &Frame::WsDisconnect { code: 1000 })
        .await;
    world.until(|w| w.event_by_path("/chat").is_some()).await;
    assert_eq!(
        world.cost_of("/chat"),
        4_000_000,
        "the first request was charged more than the CPU it reported"
    );

    // A second socket on the same flow, while another client waits for the view's
    // one slot: its message is served, and the socket is not closed `1013`.
    connect(&mut world, 2).await;
    assert_eq!(world.http.next_frame(2).await, accept());
    world.http.send(2, &Frame::WsOpened).await;
    get(&mut world, 3, OTHER_CLIENT, "/quiet").await;
    settle().await;
    world.http.send(2, &message("ping")).await;
    assert_eq!(
        world.http.next_frame(2).await,
        reply("pong"),
        "a flow that was never at its debt floor was cut 1013 while another request waited"
    );
}

#[tokio::test(start_paused = true)]
async fn a_socket_at_its_debt_cap_under_contention_is_closed_1013_while_a_quiet_route_answers() {
    // The socket's first message costs six seconds of CPU, which takes its flow to
    // the -5 s floor (`BLASTIT_FQ_MAX_DEBT` in `socket_options`).
    let script = Script::WsAndHttp {
        on_recv: vec![
            Frame::Cost {
                cpu_ns: 6_000_000_000,
            },
            reply("burn"),
        ],
        on_disconnect: Vec::new(),
        body: b"quiet".to_vec(),
    };
    let mut world = World::start(socket_options(script));
    connect(&mut world, 1).await;
    assert_eq!(world.http.next_frame(1).await, accept());
    world.http.send(1, &Frame::WsOpened).await;
    world.advance(Duration::from_secs(6)).await;
    world.http.send(1, &message("burn")).await;
    assert_eq!(world.http.next_frame(1).await, reply("burn"));

    // The socket holds the view's only admission slot, so this request waits.
    get(&mut world, 2, OTHER_CLIENT, "/quiet").await;
    settle().await;
    // Its flow is at the floor and the request waits: the next message is held,
    // and the socket is closed 1013 with the busy reason.
    world.http.send(1, &message("held")).await;
    assert_eq!(world.http.next_frame(1).await, busy_close());
    world
        .until(|w| {
            received(w, |frame| {
                matches!(frame, Frame::WsDisconnect { code: 1013 })
            })
        })
        .await;

    // The quiet request is served once the socket's view slot is free.
    let frames = world.http.response(2).await;
    assert!(
        matches!(
            frames.first(),
            Some(Frame::RespHead(RespHead { status: 200, .. }))
        ),
        "the quiet request was not answered 200: {frames:?}"
    );
    assert!(
        !received(&world, |frame| *frame == message("held")),
        "the held message reached the view"
    );
}

#[tokio::test(start_paused = true)]
async fn a_message_on_another_flow_is_not_closed_while_a_flow_sits_at_the_floor() {
    // Two sockets from two clients share the view, whose cap is two. The first
    // burns six seconds on its message, which puts its flow at the floor. The
    // second socket's message then waits in the queue beside a plain request: it
    // is not its own flow at the cap, so it is served, never closed.
    let script = Script::WsAndHttp {
        on_recv: vec![
            Frame::Cost {
                cpu_ns: 6_000_000_000,
            },
            reply("ok"),
        ],
        on_disconnect: Vec::new(),
        body: b"quiet".to_vec(),
    };
    let mut options = socket_options(script);
    options.cfg.max_workers = 2;
    let mut world = World::start(options);

    connect_as(&mut world, 1, CLIENT).await;
    assert_eq!(world.http.next_frame(1).await, accept());
    world.http.send(1, &Frame::WsOpened).await;
    world.advance(Duration::from_secs(6)).await;
    world.http.send(1, &message("burn")).await;
    assert_eq!(world.http.next_frame(1).await, reply("ok"));

    connect_as(&mut world, 2, OTHER_CLIENT).await;
    assert_eq!(world.http.next_frame(2).await, accept());
    world.http.send(2, &Frame::WsOpened).await;
    get(&mut world, 3, THIRD_CLIENT, "/quiet").await;
    settle().await;

    world.http.send(2, &message("b-msg")).await;
    world
        .until(|w| received(w, |frame| *frame == message("b-msg")))
        .await;
    assert_eq!(
        world.http.next_frame(2).await,
        reply("ok"),
        "the other flow's message was closed while it sat at the cap, not served"
    );
}

/// Unowned-CPU views: a plain view whose debt cap is 20 ms and whose debt TTL is one
/// second, so a short burn is past the cap.
fn unowned_options(process: ViewProcess, production: bool) -> Options {
    let mut options = Options::new()
        .blastfile(APP)
        .script(
            0,
            Script::Answer {
                body: b"ok".to_vec(),
            },
        )
        .one_worker()
        .fair_queued();
    options.view_process = process;
    options.cfg.fair.max_debt = Duration::from_millis(20);
    options.cfg.fair.debt_ttl = Duration::from_secs(1);
    options.cfg.production = production;
    options
}

#[tokio::test(start_paused = true)]
async fn a_production_view_that_burns_with_no_request_open_is_recycled_and_named() {
    let mut world = World::start(unowned_options(ViewProcess::BurnWhenTold, true));
    get(&mut world, 1, CLIENT, "/first").await;
    world.until(|w| w.event_by_path("/first").is_some()).await;
    let pid = world.log.lock().expect("log lock").pids[0].1;

    // The view burns with no stream open. Its debt TTL elapses, and one kernel
    // read finds the CPU no flow was charged for.
    world.tell_to_burn(pid);
    proc::wait_until_finished(pid, wait::PATIENCE);
    world.advance(Duration::from_secs(2)).await;
    world.until(|w| !unowned_actions(w).is_empty()).await;
    assert_eq!(unowned_actions(&world), vec![UnownedAction::Recycled]);
    world
        .until(|w| {
            w.log
                .lock()
                .expect("log lock")
                .retires
                .iter()
                .any(|(_, reason)| reason == "cpu_without_request")
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn in_dev_the_same_view_only_warns_and_keeps_serving() {
    let mut world = World::start(unowned_options(ViewProcess::BurnWhenTold, false));
    get(&mut world, 1, CLIENT, "/first").await;
    world.until(|w| w.event_by_path("/first").is_some()).await;
    let pid = world.log.lock().expect("log lock").pids[0].1;
    world.tell_to_burn(pid);
    proc::wait_until_finished(pid, wait::PATIENCE);
    world.advance(Duration::from_secs(2)).await;
    world.until(|w| !unowned_actions(w).is_empty()).await;
    assert_eq!(unowned_actions(&world), vec![UnownedAction::Warned]);
    assert!(
        world.log.lock().expect("log lock").retires.is_empty(),
        "dev recycled a view for CPU with no request open"
    );

    get(&mut world, 2, CLIENT, "/second").await;
    let frames = world.http.response(2).await;
    assert!(
        matches!(
            frames.first(),
            Some(Frame::RespHead(RespHead { status: 200, .. }))
        ),
        "the warned view stopped answering: {frames:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_quiet_view_is_never_recycled_for_cpu_with_no_request_open() {
    let mut world = World::start(unowned_options(ViewProcess::Idle, true));
    get(&mut world, 1, CLIENT, "/quiet").await;
    world.until(|w| w.event_by_path("/quiet").is_some()).await;
    world.advance(Duration::from_secs(2)).await;
    settle().await;
    assert!(
        unowned_actions(&world).is_empty(),
        "a quiet view was reported for CPU with no request open"
    );
    assert!(
        world.log.lock().expect("log lock").retires.is_empty(),
        "a quiet view was recycled"
    );
}

#[tokio::test(start_paused = true)]
async fn a_debt_ttl_too_long_to_reach_never_comes_due() {
    // `Duration::MAX` cannot be added to the clock: the check must neither panic
    // nor fire, and the view keeps serving.
    let mut options = unowned_options(ViewProcess::BurnWhenTold, true);
    options.cfg.fair.debt_ttl = Duration::MAX;
    let mut world = World::start(options);
    get(&mut world, 1, CLIENT, "/first").await;
    world.until(|w| w.event_by_path("/first").is_some()).await;
    let pid = world.log.lock().expect("log lock").pids[0].1;
    world.tell_to_burn(pid);
    proc::wait_until_finished(pid, wait::PATIENCE);
    world.advance(Duration::from_secs(2)).await;
    settle().await;
    assert!(unowned_actions(&world).is_empty(), "a TTL too long was due");
    get(&mut world, 2, CLIENT, "/second").await;
    let frames = world.http.response(2).await;
    assert!(
        matches!(
            frames.first(),
            Some(Frame::RespHead(RespHead { status: 200, .. }))
        ),
        "the view stopped answering: {frames:?}"
    );
}

/// Two plain routes, one view each: `/burn/*` is the view that reports little and
/// burns a lot, and `/quiet/*` answers and never spends CPU.
const BURN_AND_QUIET: &str = "view burner \"/burn/*\" {}\nview quiet \"/quiet/*\" {}\n";

#[tokio::test(start_paused = true)]
async fn a_burning_under_reporter_is_recycled_while_a_quiet_route_answers() {
    // The burner's request is held while its view burns a whole burn, and the
    // request reports only 2 ms, held for 30 ms. The close pays those 2 ms and no
    // more: the burn is the view's unowned budget `U`, not the client's. Once the
    // view is idle past the debt TTL, `U` is past the 20 ms cap, so the production
    // view is recycled, and the quiet route on its own view keeps answering.
    let gate = Arc::new(Semaphore::new(0));
    let mut options = Options::new()
        .blastfile(BURN_AND_QUIET)
        .script(
            0,
            Script::CostThenEnd {
                streamed: 0,
                end_cpu: 2_000_000,
                gate: gate.clone(),
            },
        )
        .script(
            1,
            Script::Answer {
                body: b"quiet".to_vec(),
            },
        )
        .one_worker()
        .fair_queued();
    options.view_process = ViewProcess::BurnWhenTold;
    options.cfg.max_workers = 2;
    options.cfg.fair.max_debt = Duration::from_millis(20);
    options.cfg.fair.debt_ttl = Duration::from_secs(1);
    options.cfg.production = true;
    let mut world = World::start(options);

    get(&mut world, 1, CLIENT, "/burn/1").await;
    world.until(|w| !w.dispatched_targets().is_empty()).await;
    let pid = world.log.lock().expect("log lock").pids[0].1;
    world.tell_to_burn(pid);
    proc::wait_until_finished(pid, wait::PATIENCE);
    let kernel = blastit_sys::process_cpu(pid)
        .expect("the finished process's CPU")
        .cpu_ns;
    assert!(
        kernel > 20_000_000,
        "the burner burned {kernel} ns, not well past the 20 ms cap"
    );

    world.advance(Duration::from_millis(30)).await;
    gate.add_permits(1);
    world.until(|w| w.event_by_path("/burn/1").is_some()).await;
    assert_eq!(
        world.cost_of("/burn/1"),
        2_000_000,
        "the close paid the burn its view did not report"
    );

    // Idle now, with the burn unpaid: that CPU is the view's unowned budget.
    world.advance(Duration::from_secs(2)).await;
    world.until(|w| !unowned_actions(w).is_empty()).await;
    assert_eq!(unowned_actions(&world), vec![UnownedAction::Recycled]);
    assert_eq!(
        unowned_ns(&world),
        vec![kernel - 2_000_000],
        "the unowned budget is not the kernel total less what the view reported"
    );
    world
        .until(|w| {
            w.log
                .lock()
                .expect("log lock")
                .retires
                .iter()
                .any(|(route, reason)| *route == 0 && reason == "cpu_without_request")
        })
        .await;

    get(&mut world, 2, OTHER_CLIENT, "/quiet/1").await;
    let frames = world.http.response(2).await;
    assert!(
        matches!(
            frames.first(),
            Some(Frame::RespHead(RespHead { status: 200, .. }))
        ),
        "the quiet route stopped answering: {frames:?}"
    );
}
