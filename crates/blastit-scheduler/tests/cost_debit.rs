//! The CPU charge (ADR-0018, point 7) over real sockets.
//!
//! A view streams the CPU of each send as a `COST` frame, and the scheduler
//! debits the flow when it arrives. Wall time is never a debit: a spinner that
//! burns CPU falls behind a sleeper that waits on I/O, the sleeper's wall time
//! costs it nothing, and a `COST` is capped by the wall time its stream has
//! taken, never forwarded to the client, and ignored once the response ended.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use blastit_frame::{DoneOutcome, Frame};
use blastit_scheduler::FairConfig;
use common::{Options, Script, World, head_from, resp_head};
use tokio::sync::Semaphore;

/// A spinner on `/spin/…` and a sleeper on `/sleep/…`, each its own view, with
/// one worker between them so the two compete for a single slot.
const APP: &str = "view spin \"/spin/*\" {}\nview sleep \"/sleep/*\" {}\n";

/// The spinner's client, the sleeper's client, and a third client for blockers.
const SPINNER: &str = "198.51.100.1:5000";
const SLEEPER: &str = "203.0.113.1:5000";
const OTHER: &str = "192.0.2.1:5000";

/// One worker, fair queuing with a 1 ms quantum, and the two scripts.
fn options(spin: Script, sleep: Script) -> Options {
    let mut options = Options::new()
        .blastfile(APP)
        .script(0, spin)
        .script(1, sleep);
    options.cfg.max_workers = 1;
    options.cfg.queue_size = 256;
    options.cfg.queue_timeout = Duration::from_secs(3600);
    options.cfg.request_timeout = Duration::from_secs(3600);
    options.cfg.fair_queuing = true;
    options.cfg.fair = FairConfig {
        quantum: Duration::from_millis(1),
        max_debt: Duration::from_secs(5),
        ..FairConfig::default()
    };
    options
}

/// A spinner that answers each request once `gate` grants it a permit.
fn spinner(gate: &Arc<Semaphore>, extra: Duration) -> Script {
    Script::Spin {
        body: b"ok".to_vec(),
        gate: gate.clone(),
        extra,
    }
}

/// A sleeper: its requests wait on I/O, so it reports no CPU at all.
fn sleeper(gate: &Arc<Semaphore>) -> Script {
    Script::Hold {
        body: b"ok".to_vec(),
        gate: gate.clone(),
    }
}

/// The paths the views were handed, in dispatch order.
fn dispatched(world: &World) -> Vec<String> {
    world
        .log
        .lock()
        .expect("log lock")
        .received
        .iter()
        .filter_map(|(_, _, frame)| match frame {
            Frame::ReqHead(head) => Some(String::from_utf8_lossy(&head.target).into_owned()),
            _ => None,
        })
        .collect()
}

/// Lets the scheduler read everything the client sent.
async fn settle() {
    for _ in 0..512 {
        tokio::task::yield_now().await;
    }
}

/// Sends one `GET` from `peer` as stream `stream`.
async fn send(world: &mut World, stream: u32, peer: &str, path: &str) {
    world
        .http
        .send_request(stream, head_from("GET", path, peer, None), b"")
        .await;
}

/// The CPU the request event for `path` charged, in nanoseconds.
fn cost_of(world: &World, path: &str) -> u64 {
    world
        .event_by_path(path)
        .unwrap_or_else(|| panic!("no request event for {path}"))
        .cost_ns()
}

#[tokio::test(start_paused = true)]
async fn a_spinner_falls_behind_a_sleeper_that_waits_on_io() {
    let spin_gate = Arc::new(Semaphore::new(0));
    let sleep_gate = Arc::new(Semaphore::new(0));
    let mut world = World::start(options(
        spinner(&spin_gate, Duration::ZERO),
        sleeper(&sleep_gate),
    ));

    // Warm the sleeper's view up first: a route whose view is not ready cannot
    // take a request, and the queue would serve the spinner meanwhile.
    send(&mut world, 9, OTHER, "/sleep/0").await;
    world.until(|w| !dispatched(w).is_empty()).await;
    sleep_gate.add_permits(1);
    world.until(|w| w.event_by_path("/sleep/0").is_some()).await;

    // The spinner holds the slot for 30 ms, which is 30 ms of CPU it spent.
    send(&mut world, 1, SPINNER, "/spin/1").await;
    settle().await;
    world.until(|w| dispatched(w).len() >= 2).await;
    world.advance(Duration::from_millis(30)).await;
    spin_gate.add_permits(1);
    world.until(|w| w.event_by_path("/spin/1").is_some()).await;
    assert_eq!(cost_of(&world, "/spin/1"), 30_000_000);

    // A blocker takes the slot, and the spinner and the sleeper queue behind it.
    send(&mut world, 2, OTHER, "/spin/0").await;
    settle().await;
    world.until(|w| dispatched(w).len() >= 3).await;
    send(&mut world, 3, SPINNER, "/spin/2").await;
    send(&mut world, 4, SLEEPER, "/sleep/1").await;
    settle().await;
    spin_gate.add_permits(1);
    world.until(|w| dispatched(w).len() >= 4).await;

    // The spinner is 29 ms in debt; the sleeper owes nothing, so it goes first.
    assert_eq!(
        dispatched(&world)[..4],
        ["/sleep/0", "/spin/1", "/spin/0", "/sleep/1"],
        "the sleeper waited behind the spinner's debt"
    );

    // The sleeper waits two seconds on I/O: none of that is CPU.
    world.advance(Duration::from_secs(2)).await;
    sleep_gate.add_permits(1);
    world.until(|w| w.event_by_path("/sleep/1").is_some()).await;
    assert_eq!(cost_of(&world, "/sleep/1"), 0, "wall time was charged");

    world.until(|w| dispatched(w).len() >= 5).await;
    assert_eq!(
        dispatched(&world),
        ["/sleep/0", "/spin/1", "/spin/0", "/sleep/1", "/spin/2"],
        "the spinner was not served after its debt was repaid"
    );
}

#[tokio::test(start_paused = true)]
async fn a_request_slow_in_wall_time_with_no_cost_charges_nothing() {
    let sleep_gate = Arc::new(Semaphore::new(0));
    let spin_gate = Arc::new(Semaphore::new(0));
    let mut world = World::start(options(
        spinner(&spin_gate, Duration::ZERO),
        sleeper(&sleep_gate),
    ));
    send(&mut world, 1, SLEEPER, "/sleep/1").await;
    settle().await;
    world.until(|w| !dispatched(w).is_empty()).await;
    world.advance(Duration::from_secs(2)).await;
    sleep_gate.add_permits(1);
    world.until(|w| w.event_by_path("/sleep/1").is_some()).await;
    assert_eq!(cost_of(&world, "/sleep/1"), 0);
}

#[tokio::test(start_paused = true)]
async fn a_cost_over_the_wall_time_of_its_stream_is_clamped() {
    let spin_gate = Arc::new(Semaphore::new(0));
    let sleep_gate = Arc::new(Semaphore::new(0));
    // The spinner claims an hour of CPU on top of the 30 ms it was held.
    let mut world = World::start(options(
        spinner(&spin_gate, Duration::from_secs(3600)),
        sleeper(&sleep_gate),
    ));
    send(&mut world, 1, SPINNER, "/spin/1").await;
    settle().await;
    world.until(|w| !dispatched(w).is_empty()).await;
    world.advance(Duration::from_millis(30)).await;
    spin_gate.add_permits(1);
    world.until(|w| w.event_by_path("/spin/1").is_some()).await;
    assert_eq!(
        cost_of(&world, "/spin/1"),
        30_000_000,
        "the claim was not capped by the wall time the stream took"
    );
}

#[tokio::test(start_paused = true)]
async fn a_cost_frame_is_never_forwarded_to_the_client() {
    let spin_gate = Arc::new(Semaphore::new(1));
    let sleep_gate = Arc::new(Semaphore::new(0));
    let mut world = World::start(options(
        spinner(&spin_gate, Duration::from_millis(5)),
        sleeper(&sleep_gate),
    ));
    send(&mut world, 1, SPINNER, "/spin/1").await;
    let frames = world.http.response(1).await;
    assert!(
        frames.iter().any(|frame| matches!(frame, Frame::RespEnd)),
        "the response did not end: {frames:?}"
    );
    assert!(
        frames
            .iter()
            .all(|frame| !matches!(frame, Frame::Cost { .. })),
        "a COST frame reached the client: {frames:?}"
    );
}

/// The event's `cost_ns` for one request that streams `streamed` ns of CPU as
/// `COST`, is held 30 ms of wall time, and ends reporting `end_cpu` ns in total.
async fn charged_when_streamed_then_ended(streamed: u64, end_cpu: u64) -> u64 {
    let gate = Arc::new(Semaphore::new(0));
    let sleep_gate = Arc::new(Semaphore::new(0));
    let mut world = World::start(options(
        Script::CostThenEnd {
            streamed,
            end_cpu,
            gate: gate.clone(),
        },
        sleeper(&sleep_gate),
    ));
    send(&mut world, 1, SPINNER, "/spin/1").await;
    settle().await;
    world.until(|w| !dispatched(w).is_empty()).await;
    world.advance(Duration::from_millis(30)).await;
    gate.add_permits(1);
    world.until(|w| w.event_by_path("/spin/1").is_some()).await;
    cost_of(&world, "/spin/1")
}

#[tokio::test(start_paused = true)]
async fn an_end_report_equal_to_the_streamed_cpu_adds_nothing() {
    // 10 ms streamed, 10 ms in total: the close owes nothing more.
    assert_eq!(
        charged_when_streamed_then_ended(10_000_000, 10_000_000).await,
        10_000_000,
        "the streamed CPU was debited again at the close"
    );
}

#[tokio::test(start_paused = true)]
async fn an_end_report_above_the_wall_time_is_capped_at_it() {
    // 10 ms streamed, an hour claimed in total: the total is capped by the 30 ms
    // the request was in flight, so the charge is exactly that.
    assert_eq!(
        charged_when_streamed_then_ended(10_000_000, 3_600_000_000_000).await,
        30_000_000,
        "the end report was not capped by the observed wall time"
    );
}

#[tokio::test(start_paused = true)]
async fn an_end_report_below_the_streamed_cpu_is_not_refunded() {
    // 10 ms streamed, 4 ms claimed in total: the streamed charge stands.
    assert_eq!(
        charged_when_streamed_then_ended(10_000_000, 4_000_000).await,
        10_000_000,
        "a total below the streamed CPU was refunded"
    );
}

#[tokio::test(start_paused = true)]
async fn a_cost_after_the_response_ended_charges_nothing() {
    let sleep_gate = Arc::new(Semaphore::new(0));
    // The view ends the response, then reports 7 ms of CPU, then finishes.
    let raw = Script::Raw {
        frames: vec![
            resp_head(200, 0),
            Frame::RespEnd,
            Frame::Cost { cpu_ns: 7_000_000 },
            Frame::Done {
                outcome: DoneOutcome::Completed,
            },
        ],
    };
    let mut world = World::start(options(raw, sleeper(&sleep_gate)));
    send(&mut world, 1, SPINNER, "/spin/1").await;
    world.until(|w| w.event_by_path("/spin/1").is_some()).await;
    assert_eq!(
        cost_of(&world, "/spin/1"),
        0,
        "a COST after RESP_END was charged"
    );
}
