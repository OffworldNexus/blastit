//! The drain's last responses reach the client after the scheduler has left
//! (ARCHITECTURE.md §8). The scheduler answers the one request in flight, writes
//! the whole response to `http.chan` and exits, and the front end still has to
//! write those bytes to the socket before the process goes.
//!
//! Nothing is mocked: the client is a real loopback TCP connection, the
//! scheduler end is one end of a `UnixStream::pair()`, and `serve_with` runs on
//! a runtime that is dropped the moment it returns, as `roles::http` does.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{Read, Write};
use std::net::{TcpListener as StdTcpListener, TcpStream};
use std::os::unix::net::UnixStream as StdUnixStream;
use std::sync::Arc;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use blastit_events::Event;
use blastit_frame::{Decoder, Frame, Limits, RespHead};
use blastit_http::{Emit, FLUSH_GRACE, HttpConfig, HttpError, TcpAcceptor, serve_with};
use tokio::net::{TcpListener, UnixStream};

/// The response body. Far larger than the socket buffers on either hop, so the
/// front end cannot have written all of it before the scheduler has left.
const BODY_BYTES: usize = 16 * 1024 * 1024;
/// Body bytes per `RESP_BODY` frame, well under the frame limit.
const FRAME_BYTES: usize = 256 * 1024;
/// How long any single wait may take before the test calls it a hang.
const PATIENCE: Duration = Duration::from_secs(20);

/// What one request through the front end observed.
struct Timeline {
    /// When the scheduler end of `http.chan` was dropped.
    dropped: Instant,
    /// When `serve_with` returned, and what it returned.
    returned: Instant,
    result: Result<(), HttpError>,
}

/// `len` bytes of a pattern a truncated or reordered body cannot match.
fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

/// Read the first request on the channel, up to its `REQ_END`.
fn read_request(io: &mut StdUnixStream) -> u32 {
    let mut decoder = Decoder::new(Limits::default());
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        while let Some((id, frame)) = decoder.next_frame().expect("a frame on http.chan") {
            if matches!(frame, Frame::ReqEnd) {
                return id;
            }
        }
        let read = io.read(&mut buf).expect("read http.chan");
        assert_ne!(read, 0, "http.chan closed before the request ended");
        decoder.push(&buf[..read]);
    }
}

/// The scheduler end: answer the one request with `body`, then leave.
///
/// With `release`, it waits until the client has the whole response first, so
/// the connection is idle when the channel closes. Returns when it left.
fn scheduler_leg(
    mut io: StdUnixStream,
    body: Vec<u8>,
    release: Option<mpsc::Receiver<()>>,
) -> Instant {
    let id = read_request(&mut io);
    let head = RespHead {
        status: 200,
        reason: Vec::new(),
        headers: vec![(
            b"content-length".to_vec(),
            body.len().to_string().into_bytes(),
        )],
    };
    let mut wire = Vec::new();
    blastit_frame::encode(&Frame::RespHead(head), id, &mut wire).expect("encode the head");
    for chunk in body.chunks(FRAME_BYTES) {
        blastit_frame::encode(&Frame::RespBody(chunk.to_vec()), id, &mut wire)
            .expect("encode a body frame");
    }
    blastit_frame::encode(&Frame::RespEnd, id, &mut wire).expect("encode the end");
    io.write_all(&wire)
        .expect("write the response to http.chan");
    if let Some(release) = release {
        release
            .recv_timeout(PATIENCE)
            .expect("the client read the response");
    }
    let dropped = Instant::now();
    drop(io);
    dropped
}

/// Read one `200` response with a `Content-Length` body of `len` bytes.
fn read_body(client: &mut TcpStream, len: usize) -> Vec<u8> {
    let mut raw = Vec::new();
    let head_end = loop {
        if let Some(index) = raw.windows(4).position(|window| window == b"\r\n\r\n") {
            break index + 4;
        }
        let mut chunk = [0u8; 4096];
        let read = client.read(&mut chunk).expect("read the response head");
        assert_ne!(read, 0, "closed before the response head ended");
        raw.extend_from_slice(&chunk[..read]);
    };
    let head = String::from_utf8_lossy(&raw[..head_end]).to_string();
    assert!(head.starts_with("HTTP/1.1 200 "), "status line: {head}");
    let declared: usize = head
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse().ok())
                .flatten()
        })
        .expect("a Content-Length");
    assert_eq!(declared, len, "Content-Length");

    let mut body = raw.split_off(head_end);
    let mut filled = body.len();
    body.resize(len, 0);
    while filled < len {
        let read = client.read(&mut body[filled..]).expect("read the body");
        assert_ne!(
            read, 0,
            "the response ended after {filled} of {len} body bytes"
        );
        filled += read;
    }
    body
}

/// One request through a front end whose scheduler answers with `expected` and
/// then leaves. Returns the timeline; the client stays connected until then.
fn serve_once(expected: &[u8], hold_scheduler_until_read: bool) -> Timeline {
    let listener = StdTcpListener::bind("127.0.0.1:0").expect("bind loopback");
    listener
        .set_nonblocking(true)
        .expect("non-blocking listener");
    let addr = listener.local_addr().expect("listener address");
    let (http_end, sched_end) = StdUnixStream::pair().expect("socketpair for http.chan");
    http_end
        .set_nonblocking(true)
        .expect("non-blocking http.chan");
    let (read_tx, read_rx) = mpsc::channel();
    let release = hold_scheduler_until_read.then_some(read_rx);
    let body = expected.to_vec();
    let scheduler = thread::spawn(move || scheduler_leg(sched_end, body, release));

    let (served_tx, served_rx) = mpsc::channel();
    thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let result = runtime.block_on(async move {
            let listener = TcpListener::from_std(listener).expect("adopt the listener");
            let chan = UnixStream::from_std(http_end).expect("adopt http.chan");
            let config = HttpConfig {
                stream_buffer_bytes: 2 * BODY_BYTES,
                ..HttpConfig::default()
            };
            let emit: Emit = Arc::new(|_event: Event| {});
            serve_with(TcpAcceptor::new(listener), chan, config, emit).await
        });
        let returned = Instant::now();
        // The runtime goes with the call, as `roles::http` drops it.
        drop(runtime);
        let _ = served_tx.send((result, returned));
    });

    let mut client = TcpStream::connect(addr).expect("connect to the front end");
    client
        .set_read_timeout(Some(PATIENCE))
        .expect("read timeout");
    client
        .write_all(b"GET /big HTTP/1.1\r\nHost: example.test\r\n\r\n")
        .expect("send the request");
    let body = read_body(&mut client, expected.len());
    assert!(body == expected, "the body the client read differs");
    if hold_scheduler_until_read {
        let _ = read_tx.send(());
    }

    let dropped = scheduler.join().expect("the scheduler leg");
    let (result, returned) = served_rx
        .recv_timeout(PATIENCE)
        .expect("serve_with never returned");
    drop(client);
    Timeline {
        dropped,
        returned,
        result,
    }
}

/// A response the scheduler handed over before it left is still written in
/// full, and `serve_with` returns the closed channel within a bound.
#[test]
fn a_response_handed_over_before_the_scheduler_left_is_delivered_in_full() {
    let body = pattern(BODY_BYTES);
    let timeline = serve_once(&body, false);

    assert!(
        matches!(timeline.result, Err(HttpError::ChannelClosed)),
        "serve_with must report the closed channel"
    );
    let gap = timeline
        .returned
        .saturating_duration_since(timeline.dropped);
    assert!(
        gap < FLUSH_GRACE + Duration::from_secs(2),
        "serve_with returned {gap:?} after the scheduler left"
    );
}

/// An idle keep-alive connection ends with the channel, so it does not hold the
/// return up to the flush grace.
#[test]
fn an_idle_keep_alive_connection_does_not_hold_the_return() {
    let body = b"ok".to_vec();
    let timeline = serve_once(&body, true);

    assert!(
        matches!(timeline.result, Err(HttpError::ChannelClosed)),
        "serve_with must report the closed channel"
    );
    let gap = timeline
        .returned
        .saturating_duration_since(timeline.dropped);
    assert!(
        gap < FLUSH_GRACE,
        "an idle keep-alive connection held the return for {gap:?}"
    );
}
