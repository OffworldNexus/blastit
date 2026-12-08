//! A response a view answered with a `5xx` and did not finish (#647), through the scheduler's own
//! frames over real socketpairs.
//!
//! Two shapes, both from the wire: a handler that threw after the runtime answered `500` in full
//! and reported `DONE { Errored }`, which is `bailed` and keeps its worker; and a response that
//! began with `200` and was cut (`RESP_ABORT`) before the handler's `DONE { Bailed }`, which is
//! `view_died` with the status the head carried. A failed response is never logged as `ok`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use blastit_events::Outcome;
use blastit_frame::{DoneOutcome, Frame, RequestCost};
use blastit_testkit::{proc, wait};
use common::{Options, Script, ViewProcess, World, head, resp_head};
use tokio::sync::Semaphore;

/// One route for every request, so one view serves them all (as `kernel_floor.rs`).
const APP: &str = "view app \"/*\" {}\n";

#[tokio::test(start_paused = true)]
async fn a_5xx_the_handler_threw_on_is_bailed_and_keeps_its_worker() {
    // The runtime answered `500` with a body, ended the response, and reported that the handler
    // errored. The response is complete, but the handler never returned from it.
    let script = Script::Raw {
        frames: vec![
            resp_head(500, 2),
            Frame::RespBody(b"no".to_vec()),
            Frame::RespEnd,
            Frame::Done {
                outcome: DoneOutcome::Errored,
            },
        ],
    };
    let mut world = World::start(Options::new().script(0, script));

    for (stream, path) in [(1, "/boom"), (2, "/again")] {
        world
            .http
            .send_request(stream, head("GET", path), b"")
            .await;
        let frames = world.http.response(stream).await;
        assert!(
            matches!(frames.last(), Some(Frame::RespEnd)),
            "{path}: the response was delivered whole: {frames:?}"
        );
        world.until(|w| w.event_by_path(path).is_some()).await;
        let event = world.event_by_path(path).expect("a request event");
        assert_eq!(event.status(), 500, "{path}: the status as sent");
        assert_eq!(
            event.outcome(),
            Outcome::Bailed,
            "{path}: a handler that threw did not return, so it is not ok"
        );
    }

    // The worker is kept: no retirement was asked of init, and the second request reused the first
    // worker. A thrown handler is not a bailout that retires the process.
    let log = world.log.lock().expect("log lock");
    assert!(
        log.retires.is_empty(),
        "a thrown handler must not retire its worker: {:?}",
        log.retires
    );
    assert_eq!(log.spawns.len(), 1, "one worker served both requests");
}

#[tokio::test(start_paused = true)]
async fn a_5xx_cut_after_its_head_stays_view_died_when_the_done_follows() {
    // A `500` head went out, the handler then threw: the runtime cut the response and reported
    // `DONE { Errored }`. The client got a cut, so the `DONE` must not relabel it `bailed`.
    let script = Script::Raw {
        frames: vec![
            resp_head(500, 3),
            Frame::RespBody(b"bad".to_vec()),
            Frame::RespAbort {
                reason: "the handler failed after the response head was sent".to_string(),
            },
            Frame::Done {
                outcome: DoneOutcome::Errored,
            },
        ],
    };
    let mut world = World::start(Options::new().script(0, script));

    world.http.send_request(1, head("GET", "/cut"), b"").await;
    let frames = world.http.response(1).await;
    assert!(
        matches!(frames.last(), Some(Frame::RespAbort { .. })),
        "the client sees the cut: {frames:?}"
    );
    world.until(|w| w.event_by_path("/cut").is_some()).await;
    let event = world.event_by_path("/cut").expect("a request event");
    assert_eq!(event.status(), 500, "the status the head carried");
    assert_eq!(
        event.outcome(),
        Outcome::ViewDied,
        "a 5xx cut after its head is view_died, not bailed or ok"
    );
}

#[tokio::test(start_paused = true)]
async fn a_response_cut_after_its_head_is_view_died_with_the_status_as_sent() {
    // A fatal after the head: the runtime cut the response, ended it with its cost, and reported
    // that the handler bailed. The client got the cut, so the event is `view_died`, not `ok`.
    let script = Script::Raw {
        frames: vec![
            resp_head(200, 8),
            Frame::RespBody(b"part1".to_vec()),
            Frame::RespAbort {
                reason: "the script failed after the response head was sent".to_string(),
            },
            Frame::RespEndCost {
                cost: RequestCost::new(0, None),
            },
            Frame::Done {
                outcome: DoneOutcome::Bailed,
            },
        ],
    };
    let mut world = World::start(Options::new().script(0, script));

    world.http.send_request(1, head("GET", "/fatal"), b"").await;
    let frames = world.http.response(1).await;
    assert!(
        matches!(frames.last(), Some(Frame::RespAbort { .. })),
        "the client sees the cut, not a clean end: {frames:?}"
    );
    world.until(|w| w.event_by_path("/fatal").is_some()).await;
    let event = world.event_by_path("/fatal").expect("a request event");
    assert_eq!(
        event.status(),
        200,
        "the status is the one the head carried"
    );
    assert_eq!(
        event.outcome(),
        Outcome::ViewDied,
        "a response cut after its head is view_died, never ok"
    );
}

#[tokio::test(start_paused = true)]
async fn a_5xx_cut_after_its_head_that_bails_out_is_charged_its_kernel_remainder_at_its_done() {
    // A PHP fatal after a `500` head: the response is cut, and the process reports `DONE { Bailed }`
    // only after that (`R19`'s crash). The cut is `view_died`, the request is not released before
    // its `DONE`, and the close then pays the view's kernel total, which the bailed view never
    // reported: the view is retired right after it, so that CPU could not be recycled.
    let gate = Arc::new(Semaphore::new(0));
    let script = Script::RawAfterGate {
        before: vec![
            resp_head(500, 3),
            Frame::RespBody(b"bad".to_vec()),
            Frame::RespAbort {
                reason: "the script failed after the response head was sent".to_string(),
            },
        ],
        gate: gate.clone(),
        after: vec![
            Frame::RespEndCost {
                cost: RequestCost::new(0, None),
            },
            Frame::Done {
                outcome: DoneOutcome::Bailed,
            },
        ],
    };
    let mut options = Options::new()
        .blastfile(APP)
        .script(0, script)
        .one_worker()
        .fair_queued();
    options.view_process = ViewProcess::Burn;
    options.cfg.eager_spawn = true;
    let mut world = World::start(options);
    world
        .until(|w| !w.log.lock().unwrap().pids.is_empty())
        .await;
    let pid = world.log.lock().unwrap().pids[0].1;
    proc::wait_until_finished(pid, wait::PATIENCE);
    let kernel = blastit_sys::process_cpu(pid)
        .expect("the finished process's CPU")
        .cpu_ns;
    assert!(kernel > 0, "the burning view spent no measurable CPU");

    world.http.send_request(1, head("GET", "/fatal"), b"").await;
    let frames = world.http.response(1).await;
    assert!(
        matches!(frames.last(), Some(Frame::RespAbort { .. })),
        "the client sees the cut: {frames:?}"
    );
    world.advance(Duration::from_millis(10)).await;
    assert!(
        world.event_by_path("/fatal").is_none(),
        "the cut request was released before its view's DONE"
    );

    gate.add_permits(1);
    world.until(|w| w.event_by_path("/fatal").is_some()).await;
    let event = world.event_by_path("/fatal").expect("a request event");
    assert_eq!(event.status(), 500, "the status the head carried");
    assert_eq!(
        event.outcome(),
        Outcome::ViewDied,
        "a 5xx cut after its head is view_died, not bailed"
    );
    assert_eq!(
        world.cost_of("/fatal"),
        kernel,
        "the bailed request was not charged its view's kernel total at its DONE"
    );
}
