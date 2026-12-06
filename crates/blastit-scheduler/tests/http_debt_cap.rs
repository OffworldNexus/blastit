//! The HTTP debt-floor cut over real `http.chan` and `view.chan` frames (ADR-0018
//! point 7(3)): under contention a flow at `-BLASTIT_FQ_MAX_DEBT` is cut, a started
//! stream gets `RESP_ABORT` and a pending head `503` with `Retry-After: 1`, and the
//! flow waiting behind it is admitted.
//!
//! TESTING_PLAN story: a client that floods a view with CPU cannot keep a quiet
//! client waiting, and it is left alone while nobody waits, while fair queuing is
//! off, and while it is not at the floor.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use blastit_events::Outcome;
use blastit_frame::{Frame, RespHead};
use common::{Options, Script, World, get, settle};
use tokio::sync::Semaphore;

/// Four routes, each with its own view: `/burn` streams, `/charge` ends its
/// response after a hold, `/hold` holds the only worker, and `/quiet` answers.
const APP: &str = "view burn \"/burn/*\" {}\nview charge \"/charge/*\" {}\nview hold \"/hold/*\" {}\nview quiet \"/quiet/*\" {}\n";

/// The client that floods a view with CPU, a quiet client, and a third client.
const BURNER: &str = "198.51.100.1:5000";
const QUIET: &str = "192.0.2.1:5000";
const THIRD: &str = "203.0.113.1:5000";
const FOURTH: &str = "10.0.0.4:5000";

/// Six seconds of CPU: one burst takes a flow to the `-5 s` floor.
const SIX_SECONDS: u64 = 6_000_000_000;

/// The CPU a cut stream reports after its `CANCEL`, which must be ignored.
const LATE_COST_NS: u64 = 4_000_000_000;

/// One worker, with fair queuing when `fair` is set, and the three scripts that
/// the routes `/burn`, `/charge` and `/hold` run. `/quiet` answers at once.
fn options(fair: bool, burn: Script, charge: Script, hold: Script) -> Options {
    let mut options = Options::new()
        .blastfile(APP)
        .script(0, burn)
        .script(1, charge)
        .script(2, hold)
        .one_worker();
    if fair {
        options = options.fair_queued();
    }
    options.cfg.max_view_processes = Some(4);
    options
}

/// A streaming view: each request waits for `gate`, then streams `cost_ns` of CPU
/// and stays open until the scheduler cancels it.
fn stream(cost_ns: u64, gate: &Arc<Semaphore>) -> Script {
    Script::Stream {
        cost_ns,
        late_cost_ns: LATE_COST_NS,
        gate: gate.clone(),
    }
}

/// A view that holds each request for `gate`, then reports `cost_ns` in total and
/// ends its response normally.
fn ends_after(cost_ns: u64, gate: &Arc<Semaphore>) -> Script {
    Script::CostThenEnd {
        streamed: 0,
        end_cpu: cost_ns,
        gate: gate.clone(),
    }
}

/// A view that holds each request for `gate`, then answers it.
fn holds(gate: &Arc<Semaphore>) -> Script {
    Script::Hold {
        body: b"held".to_vec(),
        gate: gate.clone(),
    }
}

/// A view that answers at once.
fn answers() -> Script {
    Script::Answer {
        body: b"ok".to_vec(),
    }
}

/// The `Retry-After` value of a response's head, if it has one.
fn retry_after(frames: &[Frame]) -> Option<Vec<u8>> {
    match frames.first()? {
        Frame::RespHead(head) => head
            .headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(b"Retry-After"))
            .map(|(_, value)| value.clone()),
        _ => None,
    }
}

/// The burner's stream is opened after `cost_ns` of CPU. Then a quiet client
/// waits behind it. The stream must stay open, because nothing made it a cut:
/// it is not at the floor, or fair queuing is off. The burner then cancels, and
/// the quiet client is admitted.
async fn a_stream_stays_open_under_contention(fair: bool, cost_ns: u64) {
    let gate = Arc::new(Semaphore::new(0));
    let mut world = World::start(options(fair, stream(cost_ns, &gate), answers(), answers()));
    get(&mut world, 1, BURNER, "/burn/1").await;
    world.until(|w| !w.dispatched_targets().is_empty()).await;
    world.advance(Duration::from_nanos(cost_ns)).await;
    gate.add_permits(1);
    assert!(
        matches!(world.http.next_frame(1).await, Frame::RespHead(_)),
        "the stream did not open"
    );
    assert!(matches!(world.http.next_frame(1).await, Frame::RespBody(_)));

    get(&mut world, 2, QUIET, "/quiet/2").await;
    settle().await;
    assert!(
        !world.http.has_frame(1),
        "the stream was cut although its flow was not cut-eligible"
    );

    world.http.send(1, &Frame::Cancel).await;
    let quiet = world.http.response(2).await;
    assert!(
        matches!(
            quiet.first(),
            Some(Frame::RespHead(RespHead { status: 200, .. }))
        ),
        "the quiet request was not answered 200: {quiet:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_flow_at_its_floor_is_cut_mid_stream_while_a_quiet_flow_waits() {
    let gate = Arc::new(Semaphore::new(0));
    let mut world = World::start(options(
        true,
        stream(SIX_SECONDS, &gate),
        answers(),
        answers(),
    ));

    // Six seconds of wall time pass before the view's gate opens, so its six
    // seconds of CPU are on the request's clock: the flow reaches the floor as
    // the stream opens.
    get(&mut world, 1, BURNER, "/burn/1").await;
    world.until(|w| !w.dispatched_targets().is_empty()).await;
    world.advance(Duration::from_secs(6)).await;
    gate.add_permits(1);
    assert!(
        matches!(world.http.next_frame(1).await, Frame::RespHead(_)),
        "the stream did not open"
    );

    // A quiet client waits behind the open stream, so the burner's stream is cut.
    get(&mut world, 2, QUIET, "/quiet/2").await;
    settle().await;
    let cut = world.http.response(1).await;
    assert!(
        matches!(cut.last(), Some(Frame::RespAbort { .. })),
        "the stream was not aborted: {cut:?}"
    );
    let quiet = world.http.response(2).await;
    assert!(
        matches!(
            quiet.first(),
            Some(Frame::RespHead(RespHead { status: 200, .. }))
        ),
        "the quiet request was not admitted: {quiet:?}"
    );

    let event = world
        .event_by_path("/burn/1")
        .expect("the burner's request event");
    assert_eq!(event.outcome(), Outcome::DebtCap);
    // The event was final at the cut, so the burner's late COST — sent after its
    // CANCEL and ignored — could not change what it reports.
    assert_eq!(world.cost_of("/burn/1"), SIX_SECONDS);
}

#[tokio::test(start_paused = true)]
async fn a_pending_head_at_its_floor_is_refused_503_while_a_quiet_flow_waits() {
    let charge = Arc::new(Semaphore::new(0));
    let hold = Arc::new(Semaphore::new(0));
    let mut world = World::start(options(
        true,
        answers(),
        ends_after(SIX_SECONDS, &charge),
        holds(&hold),
    ));

    // The burner's first request is charged six seconds: its flow is at the floor.
    get(&mut world, 1, BURNER, "/charge/1").await;
    world.until(|w| !w.dispatched_targets().is_empty()).await;
    world.advance(Duration::from_secs(6)).await;
    charge.add_permits(1);
    world.http.response(1).await;

    // A third client holds the only worker, so the burner's next request waits.
    get(&mut world, 2, THIRD, "/hold/1").await;
    world.until(|w| w.dispatched_targets().len() >= 2).await;
    get(&mut world, 3, BURNER, "/burn/2").await;
    settle().await;
    assert!(
        !world.http.has_frame(3),
        "the pending head was answered with nobody else waiting"
    );

    // A quiet client waits too: the burner's pending head is refused.
    get(&mut world, 4, QUIET, "/quiet/3").await;
    settle().await;
    let refused = world.http.response(3).await;
    assert!(
        matches!(
            refused.first(),
            Some(Frame::RespHead(RespHead { status: 503, .. }))
        ),
        "the pending head was not refused 503: {refused:?}"
    );
    assert_eq!(retry_after(&refused), Some(b"1".to_vec()));
    let event = world
        .event_by_path("/burn/2")
        .expect("the pending request's event");
    assert_eq!(event.outcome(), Outcome::DebtCap);
    assert!(
        !world.dispatched_targets().iter().any(|t| t == "/burn/2"),
        "the refused head reached a view"
    );

    // The held worker finishes, and the quiet client is admitted.
    hold.add_permits(1);
    let quiet = world.http.response(4).await;
    assert!(
        matches!(
            quiet.first(),
            Some(Frame::RespHead(RespHead { status: 200, .. }))
        ),
        "the quiet request was not admitted: {quiet:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_flow_at_its_floor_with_nothing_waiting_is_not_cut() {
    let charge = Arc::new(Semaphore::new(0));
    let mut world = World::start(options(
        true,
        answers(),
        ends_after(SIX_SECONDS, &charge),
        answers(),
    ));

    // The first request is charged six seconds, which takes its flow to the floor.
    get(&mut world, 1, BURNER, "/charge/1").await;
    world.until(|w| !w.dispatched_targets().is_empty()).await;
    world.advance(Duration::from_secs(6)).await;
    charge.add_permits(1);
    world.http.response(1).await;

    // The second request is dispatched at once, at the floor, with nothing else
    // waiting. It is not cut, and it runs to its end.
    get(&mut world, 2, BURNER, "/charge/2").await;
    world.until(|w| w.dispatched_targets().len() >= 2).await;
    settle().await;
    charge.add_permits(1);
    let frames = world.http.response(2).await;
    assert!(
        frames.iter().any(|f| matches!(f, Frame::RespEnd)),
        "the response did not end: {frames:?}"
    );
    assert!(
        !frames.iter().any(|f| matches!(f, Frame::RespAbort { .. })),
        "a flow at its floor was cut with nothing waiting: {frames:?}"
    );
    assert_eq!(
        world
            .event_by_path("/charge/2")
            .expect("the second request's event")
            .outcome(),
        Outcome::Ok
    );
}

#[tokio::test(start_paused = true)]
async fn nothing_is_cut_when_fair_queuing_is_off() {
    a_stream_stays_open_under_contention(false, SIX_SECONDS).await;
}

#[tokio::test(start_paused = true)]
async fn a_flow_short_of_the_floor_is_not_cut_under_contention() {
    a_stream_stays_open_under_contention(true, 1_000_000_000).await;
}

/// Three worker slots, and each route's one view admits one request at a time, so
/// a route whose view is busy is saturated while slots stay free.
fn saturable(burn: Script, charge: Script, hold: Script) -> Options {
    let mut options = options(true, burn, charge, hold);
    options.cfg.max_workers = 3;
    options.cfg.view_max_workers = Some(1);
    options
}

/// Gives `peer` one `/charge` request that is charged six seconds, which takes its
/// flow to the floor once that request has ended.
async fn charge_to_the_floor(world: &mut World, stream: u32, peer: &str, gate: &Arc<Semaphore>) {
    get(world, stream, peer, &format!("/charge/{stream}")).await;
    world
        .until(|w| w.dispatched_targets().len() >= stream as usize)
        .await;
    world.advance(Duration::from_nanos(SIX_SECONDS)).await;
    gate.add_permits(1);
    world.http.response(stream).await;
}

#[tokio::test(start_paused = true)]
async fn a_floor_flow_whose_only_waiter_is_its_own_queued_request_is_not_cut() {
    let charge = Arc::new(Semaphore::new(0));
    let hold = Arc::new(Semaphore::new(0));
    let mut world = World::start(options(
        true,
        answers(),
        ends_after(SIX_SECONDS, &charge),
        holds(&hold),
    ));
    charge_to_the_floor(&mut world, 1, BURNER, &charge).await;

    // THIRD holds the only worker, so BURNER's next request waits. Nobody else waits.
    get(&mut world, 2, THIRD, "/hold/1").await;
    world.until(|w| w.dispatched_targets().len() >= 2).await;
    get(&mut world, 3, BURNER, "/burn/2").await;
    settle().await;
    assert!(
        !world.http.has_frame(3),
        "a flow at its floor was cut by its own queued request"
    );

    hold.add_permits(1);
    world.http.response(2).await;
    let served = world.http.response(3).await;
    assert!(
        matches!(
            served.first(),
            Some(Frame::RespHead(RespHead { status: 200, .. }))
        ),
        "the flow's own request was not served once the worker freed: {served:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn two_flows_at_the_floor_with_queued_requests_are_both_cut_and_the_queue_keeps_moving() {
    let charge = Arc::new(Semaphore::new(0));
    let hold = Arc::new(Semaphore::new(0));
    let mut world = World::start(options(
        true,
        answers(),
        ends_after(SIX_SECONDS, &charge),
        holds(&hold),
    ));
    // BURNER and THIRD each reach the floor with their own charged request.
    charge_to_the_floor(&mut world, 1, BURNER, &charge).await;
    charge_to_the_floor(&mut world, 2, THIRD, &charge).await;

    // FOURTH holds the only worker, so both floor flows' next requests queue.
    get(&mut world, 3, FOURTH, "/hold/1").await;
    world.until(|w| w.dispatched_targets().len() >= 3).await;
    get(&mut world, 4, BURNER, "/burn/2").await;
    get(&mut world, 5, THIRD, "/burn/3").await;
    settle().await;

    // Each waits for the other, so the snapshot judges both as contended: both
    // are refused `503` with `Retry-After: 1`, and neither reaches a view.
    for stream in [4, 5] {
        let refused = world.http.response(stream).await;
        assert!(
            matches!(
                refused.first(),
                Some(Frame::RespHead(RespHead { status: 503, .. }))
            ),
            "stream {stream} was not refused 503: {refused:?}"
        );
        assert_eq!(retry_after(&refused), Some(b"1".to_vec()));
    }
    assert!(
        !world
            .dispatched_targets()
            .iter()
            .any(|t| t == "/burn/2" || t == "/burn/3"),
        "a refused head reached a view: {:?}",
        world.dispatched_targets()
    );

    // Nothing stalls: once the worker frees, a quiet client is admitted.
    get(&mut world, 6, QUIET, "/quiet/1").await;
    hold.add_permits(1);
    let held = world.http.response(3).await;
    assert!(matches!(held.first(), Some(Frame::RespHead(_))), "{held:?}");
    let admitted = world.http.response(6).await;
    assert!(
        matches!(
            admitted.first(),
            Some(Frame::RespHead(RespHead { status: 200, .. }))
        ),
        "the queue stalled after both cuts: {admitted:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_waiter_on_a_saturated_route_does_not_cut_a_stream_while_slots_are_free() {
    let burn = Arc::new(Semaphore::new(0));
    let charge = Arc::new(Semaphore::new(0));
    let hold = Arc::new(Semaphore::new(0));
    let mut world = World::start(saturable(
        stream(SIX_SECONDS, &burn),
        ends_after(SIX_SECONDS, &charge),
        holds(&hold),
    ));
    charge_to_the_floor(&mut world, 1, BURNER, &charge).await;

    // THIRD's request holds the hold route's only view. BURNER's stream runs on
    // its own route, so two of three slots are in use.
    get(&mut world, 2, THIRD, "/hold/1").await;
    world.until(|w| w.dispatched_targets().len() >= 2).await;
    get(&mut world, 3, BURNER, "/burn/2").await;
    world.until(|w| w.dispatched_targets().len() >= 3).await;
    world.advance(Duration::from_nanos(SIX_SECONDS)).await;
    burn.add_permits(1);
    assert!(matches!(world.http.next_frame(3).await, Frame::RespHead(_)));
    assert!(matches!(world.http.next_frame(3).await, Frame::RespBody(_)));

    // QUIET waits on the hold route: its view is busy at its cap, and the route
    // may not grow. Cutting the stream would free a slot QUIET cannot use.
    get(&mut world, 4, QUIET, "/hold/2").await;
    settle().await;
    assert!(
        !world.dispatched_targets().iter().any(|t| t == "/hold/2"),
        "the waiter was dispatched: the route was not saturated"
    );
    assert!(
        !world.http.has_frame(3),
        "the stream was cut for a waiter on another saturated route"
    );

    // THIRD finishes, then QUIET's own request is answered.
    hold.add_permits(1);
    world.http.response(2).await;
    hold.add_permits(1);
    let quiet = world.http.response(4).await;
    assert!(
        matches!(
            quiet.first(),
            Some(Frame::RespHead(RespHead { status: 200, .. }))
        ),
        "QUIET was not answered 200: {quiet:?}"
    );
    world.http.send(3, &Frame::Cancel).await;
}
