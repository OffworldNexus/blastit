//! A queued request for a route whose one view is ready but busy (at its worker cap).
//! Production bounds that wait by `BLASTIT_QUEUE_TIMEOUT` and answers `503`. A
//! `blastit dev` boot with a Node view waits for the one load limit instead
//! (`SchedulerConfig::busy_queue_limit`), as its dispatched request does. The view is
//! up and working the whole time: it holds its one request until the test permits it,
//! so the queued request waits on a busy view, not on a start-up.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use blastit_frame::{Ctl, Frame};
use blastit_scheduler::FirstViewBound;
use common::{Options, Script, World, get, settle};
use tokio::sync::Semaphore;

const PEER: &str = "203.0.113.7:41234";
/// The queue timeout the cases set: short, so a refusal lands inside the test's clock.
const QUEUE_TIMEOUT: Duration = Duration::from_secs(10);
/// The load limit a `blastit dev` boot with a Node view sets (the probe limit's default
/// is 120 s): far above the queue timeout.
const LOAD_LIMIT: Duration = Duration::from_secs(120);

/// The status of a response, read from its head, which always comes first.
fn status(frames: &[Frame]) -> u16 {
    let Some(Frame::RespHead(head)) = frames.first() else {
        panic!("a response starts with its head: {frames:?}");
    };
    head.status
}

/// One route with one view, which holds every request until `gate` grants a permit.
/// The view takes one request at a time, so a second request queues behind it. The
/// dispatch deadline is set far out: the held request is not the wait under test.
fn busy_world(mut options: Options, gate: &Arc<Semaphore>) -> World {
    options.cfg.queue_timeout = QUEUE_TIMEOUT;
    options.cfg.request_timeout = Duration::from_secs(3600);
    options.cfg.view_max_workers = Some(1);
    let options = options.script(
        0,
        Script::Hold {
            body: b"held".to_vec(),
            gate: gate.clone(),
        },
    );
    World::start(options)
}

/// `blastit dev` with a Node view: the busy view's queued request waits for the load limit.
/// The second request is still queued past the queue timeout, and is then served once the
/// busy view frees.
#[tokio::test(start_paused = true)]
async fn dev_keeps_a_queued_request_for_a_busy_ready_view_past_the_queue_timeout() {
    let gate = Arc::new(Semaphore::new(0));
    let mut options = Options::new();
    options.cfg.first_view_bound = FirstViewBound::Unbounded;
    options.cfg.busy_queue_limit = Some(LOAD_LIMIT);
    let mut world = busy_world(options, &gate);

    get(&mut world, 1, PEER, "/a").await;
    settle().await;
    get(&mut world, 2, PEER, "/b").await;
    settle().await;

    world.advance(QUEUE_TIMEOUT + Duration::from_secs(1)).await;
    assert!(
        !world.http.has_frame(2),
        "a queued request for a busy view is not refused at the queue timeout"
    );

    gate.add_permits(2);
    assert_eq!(
        status(&world.http.response(1).await),
        200,
        "the request the view holds is answered"
    );
    assert_eq!(
        status(&world.http.response(2).await),
        200,
        "the queued request is served by the same view once it frees"
    );
}

/// `blastit dev` with a Node view: the wait for a busy view is bounded by the load limit,
/// not unbounded. Past it the queued request is refused `503`.
#[tokio::test(start_paused = true)]
async fn dev_refuses_a_queued_request_for_a_busy_view_once_the_load_limit_passes() {
    let gate = Arc::new(Semaphore::new(0));
    let mut options = Options::new();
    options.cfg.first_view_bound = FirstViewBound::Unbounded;
    options.cfg.busy_queue_limit = Some(LOAD_LIMIT);
    let mut world = busy_world(options, &gate);

    get(&mut world, 1, PEER, "/a").await;
    settle().await;
    get(&mut world, 2, PEER, "/b").await;
    settle().await;

    world.advance(LOAD_LIMIT - Duration::from_secs(1)).await;
    assert!(!world.http.has_frame(2), "no refusal inside the load limit");

    world.advance(Duration::from_secs(2)).await;
    assert_eq!(
        status(&world.http.response(2).await),
        503,
        "past the load limit the queued request is refused"
    );
}

/// Production: a busy ready view's queued request is refused at the queue timeout, even
/// if a load limit were set, because production's first-view bound is `Bounded`.
#[tokio::test(start_paused = true)]
async fn production_refuses_a_queued_request_for_a_busy_view_at_the_queue_timeout() {
    let gate = Arc::new(Semaphore::new(0));
    let mut options = Options::new();
    options.cfg.busy_queue_limit = Some(LOAD_LIMIT);
    let mut world = busy_world(options, &gate);

    get(&mut world, 1, PEER, "/a").await;
    settle().await;
    get(&mut world, 2, PEER, "/b").await;
    settle().await;

    world.advance(QUEUE_TIMEOUT - Duration::from_secs(1)).await;
    assert!(
        !world.http.has_frame(2),
        "the request is still inside the queue timeout"
    );

    world.advance(Duration::from_secs(2)).await;
    assert_eq!(
        status(&world.http.response(2).await),
        503,
        "production refuses a queued request for a busy view at the queue timeout"
    );
}

/// `blastit dev` without a Node view sets no load limit, so its busy view keeps the queue
/// timeout: only a Node view's wait changes.
#[tokio::test(start_paused = true)]
async fn dev_without_a_node_view_keeps_the_queue_timeout_for_a_busy_view() {
    let gate = Arc::new(Semaphore::new(0));
    let mut options = Options::new();
    options.cfg.first_view_bound = FirstViewBound::Unbounded;
    let mut world = busy_world(options, &gate);

    get(&mut world, 1, PEER, "/a").await;
    settle().await;
    get(&mut world, 2, PEER, "/b").await;
    settle().await;

    world.advance(QUEUE_TIMEOUT + Duration::from_secs(1)).await;
    assert_eq!(
        status(&world.http.response(2).await),
        503,
        "without a Node view's load limit the queued request is refused at the queue timeout"
    );
}

/// Two routes: `/a` holds the one worker, and `/b`'s view is ready and idle. The global
/// budget (`max_workers = 1`) is full, so a `/b` request queues, but its view admits it:
/// the route is not busy, so the request keeps `queue_timeout`, not the load limit.
#[tokio::test(start_paused = true)]
async fn an_idle_ready_view_held_back_by_the_global_budget_keeps_the_queue_timeout() {
    const TWO_ROUTES: &str = "view a \"/a/*\" {\n  body raw unvalidated\n}\n\
        view b \"/b/*\" {\n  body raw unvalidated\n}\n";
    let gate = Arc::new(Semaphore::new(0));
    let mut options = Options::new().blastfile(TWO_ROUTES);
    options.cfg.first_view_bound = FirstViewBound::Unbounded;
    options.cfg.busy_queue_limit = Some(LOAD_LIMIT);
    options.cfg.queue_timeout = QUEUE_TIMEOUT;
    options.cfg.request_timeout = Duration::from_secs(3600);
    options.cfg.max_workers = 1;
    let options = options
        .script(
            0,
            Script::Hold {
                body: b"held".to_vec(),
                gate: gate.clone(),
            },
        )
        .script(
            1,
            Script::Answer {
                body: b"b".to_vec(),
            },
        );
    let mut world = World::start(options);

    get(&mut world, 1, PEER, "/b/warm").await;
    assert_eq!(
        status(&world.http.response(1).await),
        200,
        "the idle view answers once, so it is ready and idle"
    );
    get(&mut world, 2, PEER, "/a/hold").await;
    world.until(|w| w.dispatched_targets().len() >= 2).await;
    get(&mut world, 3, PEER, "/b/queued").await;
    settle().await;

    world.advance(QUEUE_TIMEOUT + Duration::from_secs(1)).await;
    assert!(
        world.http.has_frame(3),
        "an idle view's queued request waits only for the global budget: it keeps the queue timeout"
    );
    assert_eq!(
        status(&world.http.response(3).await),
        503,
        "refused at the queue timeout, not given the load limit"
    );
}

/// A reload hands a dev request back with the load limit it still has. The hand-back runs
/// once the view has gone, when its route has no view, so the wait must come from the
/// request's own busy limit: the request was queued behind a busy view, and it keeps that.
#[tokio::test(start_paused = true)]
async fn a_reload_hands_back_a_dev_request_queued_for_a_busy_view_with_the_load_limit_left() {
    let gate = Arc::new(Semaphore::new(0));
    let mut options = Options::new();
    options.cfg.first_view_bound = FirstViewBound::Unbounded;
    options.cfg.busy_queue_limit = Some(LOAD_LIMIT);
    let mut world = busy_world(options, &gate);

    get(&mut world, 1, PEER, "/a").await;
    settle().await;
    let worker = world.log.lock().expect("log lock").pids[0].1;
    get(&mut world, 2, PEER, "/b").await;
    settle().await;

    world.ctl_send(Ctl::ReloadDrain);
    settle().await;
    world.advance(QUEUE_TIMEOUT + Duration::from_secs(1)).await;
    assert!(
        !world.http.has_frame(2),
        "inside the load limit the queued request is neither refused nor handed back"
    );
    world.stop_view(worker);

    match world.http.next_frame(2).await {
        Frame::Retry { wait_ms } => assert!(
            (100_000..=120_000).contains(&wait_ms),
            "the load limit less the 11 s it waited is about 109 s, got {wait_ms} ms"
        ),
        other => panic!("a reload hands request 2 back, not {other:?}"),
    }
    assert_eq!(
        status(&world.http.response(1).await),
        502,
        "the request whose view died is answered 502"
    );
    world
        .finish()
        .await
        .expect("a reload's drained scheduler returns cleanly");
}
