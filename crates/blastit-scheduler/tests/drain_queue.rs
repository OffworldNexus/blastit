//! Bug #318 at the scheduler, over the real `http.chan` socket. A drain keeps a
//! queued request for a worker that is still up, and answers it with `503` and
//! `Retry-After` once no worker is left to take it; the scheduler then returns
//! cleanly. Before the fix the second case never answered, and the scheduler's
//! exit took the request with it.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;

use blastit_frame::{Ctl, Frame};
use common::{Options, Script, World, head, settle};
use tokio::sync::Semaphore;

/// The status and the `Retry-After` value of a response, read from its head,
/// which always comes first.
fn status_and_retry_after(frames: &[Frame]) -> (u16, Option<Vec<u8>>) {
    let Some(Frame::RespHead(head)) = frames.first() else {
        panic!("a response starts with its head: {frames:?}");
    };
    let retry_after = head
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(b"Retry-After"))
        .map(|(_, value)| value.clone());
    (head.status, retry_after)
}

/// A held world: one worker, which holds every request until the test permits it.
fn held_world(gate: &Arc<Semaphore>) -> World {
    World::start(Options::new().one_worker().script(
        0,
        Script::Hold {
            body: b"held".to_vec(),
            gate: gate.clone(),
        },
    ))
}

/// A drain while the worker is still up leaves the queued request to it: the
/// worker answers `A`, then serves `B` as it frees, and only then does the
/// scheduler return.
#[tokio::test(start_paused = true)]
async fn a_drain_keeps_a_queued_request_for_a_worker_that_is_still_up() {
    let gate = Arc::new(Semaphore::new(0));
    let mut world = held_world(&gate);

    world.http.send_request(1, head("GET", "/a"), b"").await;
    settle().await;
    world.http.send_request(3, head("GET", "/b"), b"").await;
    settle().await;

    world.ctl_send(Ctl::Drain);
    settle().await;

    gate.add_permits(1);
    let (status, _) = status_and_retry_after(&world.http.response(1).await);
    assert_eq!(status, 200, "the request the worker holds is answered");
    gate.add_permits(1);
    let (status, _) = status_and_retry_after(&world.http.response(3).await);
    assert_eq!(
        status, 200,
        "the queued request is served by the same worker"
    );
    world
        .finish()
        .await
        .expect("a drained scheduler returns cleanly");
}

/// The state a reload cycle drains in: the only worker is gone (its view was
/// retired), nothing can fork a replacement during a drain, and a request is
/// still queued behind it. That request is answered `503` with `Retry-After`,
/// and the scheduler returns instead of leaving it to its client's timeout.
#[tokio::test(start_paused = true)]
async fn a_drain_refuses_a_queued_request_once_no_worker_is_left() {
    let gate = Arc::new(Semaphore::new(0));
    let mut world = held_world(&gate);

    world.http.send_request(1, head("GET", "/a"), b"").await;
    settle().await;
    world.http.send_request(3, head("GET", "/b"), b"").await;
    settle().await;
    let worker = world.log.lock().expect("log lock").pids[0].1;

    world.ctl_send(Ctl::Drain);
    settle().await;
    world.stop_view(worker);

    let (status, retry_after) = status_and_retry_after(&world.http.response(3).await);
    assert_eq!(status, 503, "a queued request with no worker is refused");
    let seconds = retry_after
        .as_deref()
        .and_then(|value| std::str::from_utf8(value).ok())
        .and_then(|text| text.parse::<u64>().ok());
    assert!(
        seconds.is_some_and(|seconds| seconds >= 1),
        "Retry-After names a wait of at least one second: {retry_after:?}"
    );

    let (status, _) = status_and_retry_after(&world.http.response(1).await);
    assert_eq!(status, 502, "the request whose worker died is answered 502");
    world
        .finish()
        .await
        .expect("a drained scheduler returns cleanly");
}
