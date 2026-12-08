//! #643: a save that does not load, at the scheduler, over the real `ctl.chan` and
//! `http.chan` frames. While `DEV_ERROR` stands, a request for a view is answered `500` at
//! once, with the sentence the refused save names, and no view is asked or spawned for it.
//! `DEV_OK` serves the view again. The page is plain text unless the request's `Accept`
//! names `text/html`, and a `HEAD` gets the head only.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use blastit_frame::{Ctl, Frame, ReqHead, RespHead};
use common::{Options, Script, World, head, settle};
use tokio::sync::Semaphore;

/// The sentence a refused save names. It holds the characters an HTML page must escape.
const SENTENCE: &str = "Node entry \"/app/server.mjs\": SyntaxError: <b>x</b> & 'y'";

/// The last line of every error page: what the developer does next.
const SAVE_A_FIX: &str = "save a fix to serve the app again\n";

/// The status, the `Content-Type` and the whole body of one answer.
struct Answer {
    status: u16,
    content_type: String,
    body: String,
}

/// The `Content-Type` of a response head, or empty when it has none.
fn content_type(head: &RespHead) -> String {
    head.headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(b"content-type"))
        .map(|(_, value)| String::from_utf8_lossy(value).into_owned())
        .unwrap_or_default()
}

/// The answer to stream `id`, read to its `RESP_END`. The wait is bounded, so an answer that
/// never comes is a failure, not a hang.
async fn answer(world: &mut World, id: u32) -> Answer {
    tokio::time::timeout(Duration::from_secs(5), async {
        let head = match world.http.next_frame(id).await {
            Frame::RespHead(head) => head,
            other => panic!("a response starts with its head, got {other:?}"),
        };
        let mut body = Vec::new();
        loop {
            match world.http.next_frame(id).await {
                Frame::RespBody(chunk) => body.extend_from_slice(&chunk),
                Frame::RespEnd => break,
                other => panic!("a response ends with RESP_END, got {other:?}"),
            }
        }
        Answer {
            status: head.status,
            content_type: content_type(&head),
            body: String::from_utf8_lossy(&body).into_owned(),
        }
    })
    .await
    .expect("the answer arrives at once")
}

/// A view that answers every request with `body`.
fn answering(body: &[u8]) -> Script {
    Script::Answer {
        body: body.to_vec(),
    }
}

/// A `GET` for `target` whose `Accept` header is `accept`.
fn head_accepting(target: &str, accept: &str) -> ReqHead {
    let mut request = head("GET", target);
    request
        .headers
        .push((b"Accept".to_vec(), accept.as_bytes().to_vec()));
    request
}

/// How many views the scheduler has spawned so far.
fn spawned(world: &World) -> usize {
    world.log.lock().expect("log lock").pids.len()
}

/// A request for a view is answered `500` at once while the save is broken: the page names
/// the sentence, and no view is asked or spawned for it.
#[tokio::test(start_paused = true)]
async fn a_request_for_a_view_is_answered_500_at_once_and_no_view_is_asked() {
    let mut world = World::start(Options::new().script(0, answering(b"view")));
    world.ctl_send(Ctl::DevError {
        detail: SENTENCE.to_owned(),
    });
    settle().await;
    let before = spawned(&world);

    world.http.send_request(1, head("GET", "/a"), b"").await;
    let reply = answer(&mut world, 1).await;
    assert_eq!(reply.status, 500);
    assert_eq!(reply.content_type, "text/plain; charset=utf-8");
    assert!(reply.body.starts_with(SENTENCE), "{}", reply.body);
    assert!(reply.body.ends_with(SAVE_A_FIX), "{}", reply.body);
    assert_eq!(
        spawned(&world),
        before,
        "no view is spawned for the request"
    );
    assert!(
        world.dispatched_targets().is_empty(),
        "no view is asked for the request"
    );
}

/// The page is HTML for a client that asks for it, and every character of the sentence that
/// HTML would read as markup is escaped. A client that sends `*/*` gets the text.
#[tokio::test(start_paused = true)]
async fn the_page_is_html_only_for_a_client_that_asks_for_it_and_escapes_the_sentence() {
    let mut world = World::start(Options::new().script(0, answering(b"view")));
    world.ctl_send(Ctl::DevError {
        detail: SENTENCE.to_owned(),
    });
    settle().await;

    world
        .http
        .send_request(1, head_accepting("/a", "text/html,*/*;q=0.8"), b"")
        .await;
    let page = answer(&mut world, 1).await;
    assert_eq!(page.status, 500);
    assert_eq!(page.content_type, "text/html; charset=utf-8");
    assert!(
        page.body.contains(
            "<pre>Node entry &quot;/app/server.mjs&quot;: SyntaxError: &lt;b&gt;x&lt;/b&gt; \
             &amp; &#39;y&#39;</pre>"
        ),
        "the sentence is escaped inside the page: {}",
        page.body
    );
    assert!(page.body.contains(SAVE_A_FIX.trim_end()), "{}", page.body);

    world
        .http
        .send_request(3, head_accepting("/a", "*/*"), b"")
        .await;
    let text = answer(&mut world, 3).await;
    assert_eq!(text.status, 500);
    assert_eq!(text.content_type, "text/plain; charset=utf-8");
    assert!(text.body.starts_with(SENTENCE), "{}", text.body);
}

/// A `HEAD` gets the `500` head a `GET` would, and no body.
#[tokio::test(start_paused = true)]
async fn a_head_request_gets_the_500_head_and_no_body() {
    let mut world = World::start(Options::new().script(0, answering(b"view")));
    world.ctl_send(Ctl::DevError {
        detail: SENTENCE.to_owned(),
    });
    settle().await;

    world.http.send_request(1, head("HEAD", "/a"), b"").await;
    let reply = answer(&mut world, 1).await;
    assert_eq!(reply.status, 500);
    assert_eq!(reply.body, "", "a HEAD carries no body");
}

/// A request already queued behind a held view is answered `500` the moment the save breaks,
/// without waiting for that view. The request the view holds keeps its own fate.
#[tokio::test(start_paused = true)]
async fn a_queued_request_is_answered_as_soon_as_the_save_breaks() {
    let gate = Arc::new(Semaphore::new(0));
    let mut world = World::start(Options::new().one_worker().script(
        0,
        Script::Hold {
            body: b"held".to_vec(),
            gate: gate.clone(),
        },
    ));
    world.http.send_request(1, head("GET", "/a"), b"").await;
    settle().await;
    let worker = world.log.lock().expect("log lock").pids[0].1;
    world.http.send_request(3, head("GET", "/b"), b"").await;
    settle().await;

    world.ctl_send(Ctl::DevError {
        detail: SENTENCE.to_owned(),
    });
    let queued = answer(&mut world, 3).await;
    assert_eq!(queued.status, 500, "the queued request is answered at once");
    assert!(queued.body.starts_with(SENTENCE), "{}", queued.body);

    world.stop_view(worker);
    assert_eq!(
        answer(&mut world, 1).await.status,
        502,
        "the request its view held keeps that view's fate"
    );
}

/// `DEV_OK` serves the app again: the next request for the view is answered by the view.
#[tokio::test(start_paused = true)]
async fn dev_ok_serves_the_view_again() {
    let mut world = World::start(Options::new().script(0, answering(b"view")));
    world.ctl_send(Ctl::DevError {
        detail: SENTENCE.to_owned(),
    });
    settle().await;
    world.http.send_request(1, head("GET", "/a"), b"").await;
    assert_eq!(answer(&mut world, 1).await.status, 500);

    world.ctl_send(Ctl::DevOk);
    settle().await;
    world.http.send_request(3, head("GET", "/a"), b"").await;
    let served = answer(&mut world, 3).await;
    assert_eq!(served.status, 200);
    assert_eq!(served.body, "view");
}

/// An empty detail is the plain `500` a dev server bound beyond loopback gives: no sentence,
/// and no page, whatever the request asks for.
#[tokio::test(start_paused = true)]
async fn an_empty_detail_is_a_plain_500_with_no_detail() {
    let mut world = World::start(Options::new().script(0, answering(b"view")));
    world.ctl_send(Ctl::DevError {
        detail: String::new(),
    });
    settle().await;

    world
        .http
        .send_request(1, head_accepting("/a", "text/html"), b"")
        .await;
    let reply = answer(&mut world, 1).await;
    assert_eq!(reply.status, 500);
    assert_eq!(reply.content_type, "text/plain; charset=utf-8");
    assert_eq!(reply.body, "internal server error\n");
}

/// The detail is one line of at most a kibibyte: control characters become spaces and runs of
/// whitespace collapse, and a long sentence is cut on a character boundary with an ellipsis.
#[tokio::test(start_paused = true)]
async fn the_detail_is_one_line_and_at_most_a_kibibyte() {
    let mut world = World::start(Options::new().script(0, answering(b"view")));
    let detail = format!("first\u{1b}[31m line\u{0} {}", "x".repeat(4096));
    world.ctl_send(Ctl::DevError { detail });
    settle().await;

    world.http.send_request(1, head("GET", "/a"), b"").await;
    let reply = answer(&mut world, 1).await;
    assert_eq!(reply.status, 500);
    assert!(
        !reply.body.contains('\u{1b}') && !reply.body.contains('\0'),
        "no control character reaches the page: {:?}",
        reply.body
    );
    assert!(
        reply.body.starts_with("first [31m line x"),
        "a control character reads as a space: {:?}",
        reply.body
    );
    assert!(
        reply.body.contains("…\nsave a fix to serve the app again"),
        "a cut detail ends with an ellipsis before the last line: {:?}",
        reply.body
    );
    assert!(reply.body.ends_with(SAVE_A_FIX), "{:?}", reply.body);
    assert!(
        reply.body.len() <= 1024 + 64,
        "the detail is capped: {} bytes",
        reply.body.len()
    );
}
