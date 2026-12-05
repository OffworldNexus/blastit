//! The first request to a route whose view is still starting. Production bounds
//! that wait by the larger of the queue and request timeouts and refuses it
//! `503` past the bound; `blastit dev` (`FirstViewBound::Unbounded`) waits for
//! the view's `READY` however late it comes. The view's `READY` is held back
//! by `Options::ready_after`, so the start-up is real scheduler time.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::time::Duration;

use blastit_frame::Frame;
use blastit_scheduler::FirstViewBound;
use common::{Options, World, get};

const PEER: &str = "203.0.113.7:41234";

/// The status of a response, read from its head, which always comes first.
fn status(frames: &[Frame]) -> u16 {
    let Some(Frame::RespHead(head)) = frames.first() else {
        panic!("a response starts with its head: {frames:?}");
    };
    head.status
}

/// The view is ready 90 s after it is forked. The default queue timeout is 60 s
/// and the request timeout 30 s, so the production bound for a cold route is 60 s.
#[tokio::test(start_paused = true)]
async fn production_refuses_a_first_request_at_the_bound_while_its_view_starts() {
    let mut world = World::start(Options::new().ready_after(Duration::from_secs(90)));
    get(&mut world, 1, PEER, "/").await;

    world.advance(Duration::from_secs(59)).await;
    assert!(
        !world.http.has_frame(1),
        "the request is still inside the bound"
    );

    world.advance(Duration::from_secs(2)).await;
    assert_eq!(
        status(&world.http.response(1).await),
        503,
        "the first request is refused at the bound, before the view is ready"
    );
}

/// Same view, same start-up, no bound: the request is still waiting after the
/// production bound has passed, and is answered once the view is `READY`.
#[tokio::test(start_paused = true)]
async fn dev_serves_a_first_request_once_its_view_is_ready_however_late() {
    let mut options = Options::new().ready_after(Duration::from_secs(90));
    options.cfg.first_view_bound = FirstViewBound::Unbounded;
    let mut world = World::start(options);
    get(&mut world, 1, PEER, "/").await;

    world.advance(Duration::from_secs(61)).await;
    assert!(
        !world.http.has_frame(1),
        "no refusal once the production bound has passed"
    );

    world.advance(Duration::from_secs(60)).await;
    assert_eq!(
        status(&world.http.response(1).await),
        200,
        "the first request is answered by the view that became ready"
    );
}
