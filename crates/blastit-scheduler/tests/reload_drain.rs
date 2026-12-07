//! #545 at the scheduler, over the real `http.chan` socket. A reload's drain
//! never refuses a request it cannot serve: it hands each one it did not dispatch
//! back to http (`Frame::Retry`, with the wait its queue timeout leaves), so the
//! replacement serves it. A request whose queue timeout ran out is still answered
//! `503` by the queue. (A graceful shutdown's drain keeps its `503`: `drain_queue.rs`.)

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use blastit_frame::{Ctl, Frame};
use common::{Options, Script, World, head, settle};
use tokio::sync::Semaphore;

/// A world whose one worker holds every request until the test permits it.
fn held_world(gate: &Arc<Semaphore>, options: Options) -> World {
    World::start(options.script(
        0,
        Script::Hold {
            body: b"held".to_vec(),
            gate: gate.clone(),
        },
    ))
}

/// The status of a response, read from its head, which always comes first.
async fn status_of(world: &mut World, id: u32) -> u16 {
    match world.http.next_frame(id).await {
        Frame::RespHead(head) => head.status,
        other => panic!("a response starts with its head, got {other:?}"),
    }
}

/// A reload's drain: a request queued before it, and one that arrives during it,
/// are never dispatched. Once the worker is gone, both are handed back to http with
/// the wait they have left, and nothing is refused.
#[tokio::test(start_paused = true)]
async fn a_reload_drain_hands_back_the_requests_it_never_dispatched() {
    let gate = Arc::new(Semaphore::new(0));
    let mut world = held_world(&gate, Options::new().one_worker());

    world.http.send_request(1, head("GET", "/a"), b"").await;
    settle().await;
    let worker = world.log.lock().expect("log lock").pids[0].1;
    world.http.send_request(3, head("GET", "/b"), b"").await;
    settle().await;

    world.ctl_send(Ctl::ReloadDrain);
    settle().await;
    world.http.send_request(5, head("GET", "/c"), b"").await;
    settle().await;
    world.stop_view(worker);

    for id in [3, 5] {
        match world.http.next_frame(id).await {
            Frame::Retry { wait_ms } => assert!(
                (3_000_000..=3_600_000).contains(&wait_ms),
                "the wait left is the one-hour queue timeout less what it waited: {wait_ms} ms"
            ),
            other => panic!("a reload hands request {id} back, not {other:?}"),
        }
    }
    assert_eq!(
        status_of(&mut world, 1).await,
        502,
        "the request whose worker died is answered 502"
    );
    world
        .finish()
        .await
        .expect("a reload's drained scheduler returns cleanly");
}

/// A request queued past its queue timeout is answered `503` by the queue while
/// the drain runs: its wait is over, so the replacement is not handed it.
#[tokio::test(start_paused = true)]
async fn a_reload_drain_answers_a_request_past_its_queue_timeout_with_503() {
    let gate = Arc::new(Semaphore::new(0));
    let mut options = Options::new().one_worker();
    options.cfg.queue_timeout = Duration::from_secs(60);
    let mut world = held_world(&gate, options);

    world.http.send_request(1, head("GET", "/a"), b"").await;
    settle().await;
    let worker = world.log.lock().expect("log lock").pids[0].1;
    world.http.send_request(3, head("GET", "/b"), b"").await;
    settle().await;

    world.ctl_send(Ctl::ReloadDrain);
    settle().await;
    world.advance(Duration::from_secs(61)).await;
    assert_eq!(
        status_of(&mut world, 3).await,
        503,
        "a request past its queue timeout is refused, not handed back"
    );

    world.stop_view(worker);
    assert_eq!(status_of(&mut world, 1).await, 502);
    world
        .finish()
        .await
        .expect("a reload's drained scheduler returns cleanly");
}

/// A websocket upgrade queued during a reload is refused `503`, never handed back:
/// the replacement cannot take a socket the client already opened (#545).
#[tokio::test(start_paused = true)]
async fn a_websocket_upgrade_queued_during_a_reload_is_refused_not_handed_back() {
    // A Node route takes upgrades, so the upgrade is queued behind the held worker;
    // on a route that takes none it is refused `501` before it is queued.
    const NODE: &str =
        "entrypoint node \"handler.mjs\"\n\nview app \"/*\" {\n  body raw unvalidated\n}\n";
    let gate = Arc::new(Semaphore::new(0));
    let mut world = held_world(&gate, Options::new().blastfile(NODE).one_worker());

    world.http.send_request(1, head("GET", "/a"), b"").await;
    settle().await;
    let worker = world.log.lock().expect("log lock").pids[0].1;
    let upgrade = Frame::WsConnect {
        head: head("GET", "/chat"),
        subprotocols: Vec::new(),
    };
    world.http.send(3, &upgrade).await;
    settle().await;

    world.ctl_send(Ctl::ReloadDrain);
    settle().await;
    world.stop_view(worker);

    assert_eq!(
        status_of(&mut world, 3).await,
        503,
        "a queued upgrade is refused, not handed back"
    );
    assert_eq!(status_of(&mut world, 1).await, 502);
    world
        .finish()
        .await
        .expect("a reload's drained scheduler returns cleanly");
}
