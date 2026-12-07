//! §7 "HTTP/1.1 framing & body enforcement": request framing, the `body`
//! policies **as the framing layer sees them**, payload size limits, client
//! disconnects and timeouts, the accept-loop connection cap, and the refusals
//! that stop `Content-Length`/`Transfer-Encoding` request smuggling, protocol
//! upgrades and non-routable request targets.
//!
//! The codec refusals (malformed JSON, duplicate keys, BOM, lone surrogate, a
//! bad form escape, `body none` **with** a body) belong to
//! `crates/blastit-ingress/tests/critical_ingress.rs`; this crate does not
//! depend on `blastit-ingress` and nothing here duplicates them. What is
//! asserted below is the framing promise: a body crosses this layer byte for
//! byte, only its *framing* is inspected, and an event never carries a header
//! value, a target or a body. `RESULT.md` holds the case map.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use blastit_events::{Event, EventKind, encode_json};
use blastit_frame::{Decoder, Frame, Limits, RespHead};
use blastit_http::{
    BUFFERED_BODY_BUDGET_BYTES, BufferBudget, Emit, HttpConfig, HttpError, Server, TcpAcceptor,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UnixStream};
use tokio::task::JoinHandle;

/// The address every connection is accepted from.
const PEER: &str = "203.0.113.7:54321";
const PEER_IP: &str = "203.0.113.7";
/// How long a test waits for bytes before deciding they are not coming.
const PATIENCE: Duration = Duration::from_secs(5);
/// How long a test waits to decide a response will not continue.
const QUIET: Duration = Duration::from_millis(200);

//
// Harness: a scripted scheduler on one end of a socketpair, a client on the
// other, and one front end in between.
//

/// The scheduler end of `http.chan`, driven directly here.
struct Scheduler {
    io: UnixStream,
    decoder: Decoder,
    buf: Vec<u8>,
}

impl Scheduler {
    fn new(io: UnixStream) -> Self {
        Self {
            io,
            decoder: Decoder::new(Limits::default()),
            buf: vec![0u8; 64 * 1024],
        }
    }

    /// The next frame, `WINDOW` (flow control) skipped.
    async fn next(&mut self) -> (u32, Frame) {
        loop {
            if let Some(frame) = self.raw_next(PATIENCE).await {
                if !matches!(frame.1, Frame::Window { .. }) {
                    return frame;
                }
            } else {
                panic!("http.chan went quiet");
            }
        }
    }

    async fn raw_next(&mut self, wait: Duration) -> Option<(u32, Frame)> {
        loop {
            if let Some(frame) = self.decoder.next_frame().expect("frame on http.chan") {
                return Some(frame);
            }
            let read = tokio::time::timeout(wait, self.io.read(&mut self.buf))
                .await
                .ok()?
                .expect("read http.chan");
            assert_ne!(read, 0, "http.chan closed");
            self.decoder.push(&self.buf[..read]);
        }
    }

    /// The next frame, or `None` when nothing arrives within `wait`.
    async fn next_within(&mut self, wait: Duration) -> Option<(u32, Frame)> {
        loop {
            match self.raw_next(wait).await? {
                (_, Frame::Window { .. }) => continue,
                frame => return Some(frame),
            }
        }
    }

    async fn head(&mut self) -> (u32, blastit_frame::ReqHead) {
        match self.next().await {
            (id, Frame::ReqHead(head)) => (id, head),
            other => panic!("expected REQ_HEAD, got {other:?}"),
        }
    }

    async fn body(&mut self) -> Vec<u8> {
        match self.next().await {
            (_, Frame::ReqBody(body)) => body,
            other => panic!("expected REQ_BODY, got {other:?}"),
        }
    }

    async fn end(&mut self) -> u32 {
        match self.next().await {
            (id, Frame::ReqEnd) => id,
            other => panic!("expected REQ_END, got {other:?}"),
        }
    }

    async fn cancel(&mut self) -> u32 {
        match self.next().await {
            (id, Frame::Cancel) => id,
            other => panic!("expected CANCEL, got {other:?}"),
        }
    }

    /// Every `REQ_BODY` of the request up to its `REQ_END`.
    async fn whole_body(&mut self, id: u32) -> Vec<u8> {
        let mut body = Vec::new();
        loop {
            match self.next().await {
                (_, Frame::ReqBody(chunk)) => body.extend_from_slice(&chunk),
                (ended, Frame::ReqEnd) => {
                    assert_eq!(ended, id, "REQ_END for the wrong stream");
                    return body;
                }
                other => panic!("expected body frames, got {other:?}"),
            }
        }
    }

    /// The body bytes already forwarded, and then the stream's `CANCEL`.
    async fn until_cancelled(&mut self) -> u32 {
        loop {
            match self.next().await {
                (_, Frame::ReqBody(_)) => continue,
                (id, Frame::Cancel) => return id,
                other => panic!("expected body frames or CANCEL, got {other:?}"),
            }
        }
    }

    async fn send(&mut self, id: u32, frame: &Frame) {
        let mut wire = Vec::new();
        Limits::default()
            .encode(frame, id, &mut wire)
            .expect("encode");
        tokio::time::timeout(PATIENCE, self.io.write_all(&wire))
            .await
            .expect("http.chan went quiet")
            .expect("write http.chan");
    }

    /// Answer a request: head, one body frame, end.
    async fn respond(&mut self, id: u32, status: u16, headers: &[(&str, &str)], body: &[u8]) {
        let head = RespHead {
            status,
            reason: Vec::new(),
            headers: headers
                .iter()
                .map(|(name, value)| (name.as_bytes().to_vec(), value.as_bytes().to_vec()))
                .collect(),
        };
        self.send(id, &Frame::RespHead(head)).await;
        if !body.is_empty() {
            self.send(id, &Frame::RespBody(body.to_vec())).await;
        }
        self.send(id, &Frame::RespEnd).await;
    }
}

/// One client connection, as the load balancer would drive it.
struct Client<IO = tokio::io::DuplexStream> {
    io: IO,
    pending: Vec<u8>,
}

impl<IO: AsyncRead + AsyncWrite + Unpin> Client<IO> {
    fn new(io: IO) -> Self {
        Self {
            io,
            pending: Vec::new(),
        }
    }

    async fn write(&mut self, bytes: &[u8]) {
        tokio::time::timeout(PATIENCE, self.io.write_all(bytes))
            .await
            .expect("the front end stopped reading")
            .expect("write to the front end");
    }

    /// Read more bytes; `0` means the connection closed.
    async fn fill(&mut self) -> usize {
        let mut buf = vec![0u8; 4096];
        let read = tokio::time::timeout(PATIENCE, self.io.read(&mut buf))
            .await
            .expect("the front end stopped answering")
            .expect("read from the front end");
        self.pending.extend_from_slice(&buf[..read]);
        read
    }

    async fn read_head(&mut self) -> Vec<u8> {
        let mut scanned = 0usize;
        loop {
            let from = scanned.saturating_sub(3);
            if let Some(index) = find(&self.pending[from..], b"\r\n\r\n") {
                return self.pending.drain(..from + index + 4).collect();
            }
            scanned = self.pending.len();
            assert_ne!(self.fill().await, 0, "closed before the head ended");
        }
    }

    async fn read_to_end(&mut self) -> Vec<u8> {
        while self.fill().await != 0 {}
        std::mem::take(&mut self.pending)
    }

    /// One whole response: head plus the body its own headers frame.
    async fn read_response(&mut self) -> Vec<u8> {
        let mut out = self.read_head().await;
        if let Some(len) = content_length(&out) {
            while self.pending.len() < len {
                assert_ne!(self.fill().await, 0, "closed mid-body");
            }
            out.extend(self.pending.drain(..len));
        } else {
            loop {
                out.extend_from_slice(&std::mem::take(&mut self.pending));
                if out.ends_with(b"0\r\n\r\n") {
                    break;
                }
                assert_ne!(self.fill().await, 0, "closed mid-chunked-body");
            }
        }
        out
    }

    /// Whatever arrives within `wait`; `Some(vec![])` means it was closed.
    async fn read_within(&mut self, wait: Duration) -> Option<Vec<u8>> {
        if !self.pending.is_empty() {
            return Some(std::mem::take(&mut self.pending));
        }
        let mut buf = vec![0u8; 4096];
        match tokio::time::timeout(wait, self.io.read(&mut buf)).await {
            Err(_) => None,
            Ok(Err(_)) | Ok(Ok(0)) => Some(Vec::new()),
            Ok(Ok(read)) => {
                buf.truncate(read);
                Some(buf)
            }
        }
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// The response's `Content-Length`, when it declared one.
fn content_length(raw: &[u8]) -> Option<usize> {
    String::from_utf8_lossy(raw).split("\r\n").find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("content-length")
            .then(|| value.trim().parse().ok())
            .flatten()
    })
}

/// Everything the front end emitted.
#[derive(Clone, Default)]
struct Events(Arc<Mutex<Vec<Event>>>);

impl Events {
    fn emit(&self) -> Emit {
        let log = Arc::clone(&self.0);
        Arc::new(move |event| {
            log.lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .push(event);
        })
    }

    fn all(&self) -> Vec<Event> {
        self.0
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }

    /// The `http.rejected` events, as `(status, reason)`.
    fn rejections(&self) -> Vec<(u16, String)> {
        self.all()
            .into_iter()
            .filter_map(|event| match event.kind() {
                EventKind::HttpRejected(rejected) => {
                    Some((rejected.status(), rejected.reason().as_str().to_string()))
                }
                _ => None,
            })
            .collect()
    }
}

/// One front end and one connection to it.
struct Harness {
    client: Client,
    scheduler: Scheduler,
    events: Events,
    /// Owns the connection task. Dropping a tokio `JoinHandle` detaches the
    /// task rather than cancelling it, so this field only records ownership.
    _task: JoinHandle<Result<(), HttpError>>,
}

impl Harness {
    fn start(cfg: HttpConfig) -> Self {
        Self::start_budgeted(cfg, BufferBudget::new(BUFFERED_BODY_BUDGET_BYTES))
    }

    /// [`Harness::start`] with the buffer budget handed in, so a test can read it.
    fn start_budgeted(cfg: HttpConfig, budget: Arc<BufferBudget>) -> Self {
        let (http_chan, scheduler_chan) = UnixStream::pair().expect("socketpair");
        let events = Events::default();
        let server = Arc::new(Server::with_budget(http_chan, cfg, events.emit(), budget));
        let (server_side, client_side) = tokio::io::duplex(1 << 20);
        let task = tokio::spawn(async move { server.serve_connection(server_side, PEER).await });
        Self {
            client: Client::new(client_side),
            scheduler: Scheduler::new(scheduler_chan),
            events,
            _task: task,
        }
    }
}

/// The status line of a refusal the front end wrote itself.
fn refusal(status: u16, phrase: &str) -> Vec<u8> {
    format!("HTTP/1.1 {status} {phrase}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
        .into_bytes()
}

/// Write `request`, read the refusal, and check the event it produced.
async fn refusal_for(cfg: HttpConfig, request: &[u8], status: u16, phrase: &str, reason: &str) {
    let mut h = Harness::start(cfg);
    h.client.write(request).await;
    assert_eq!(
        h.client.read_to_end().await,
        refusal(status, phrase),
        "request {request:?}"
    );
    assert_eq!(
        h.events.rejections(),
        [(status, reason.to_string())],
        "request {request:?}"
    );
    assert!(
        h.scheduler.next_within(QUIET).await.is_none(),
        "a refused request never reaches the scheduler"
    );
}

//
// Request framing (§2.3).
//

#[tokio::test]
async fn a_chunked_body_is_dechunked_and_its_hop_headers_dropped() {
    let mut h = Harness::start(HttpConfig::default());
    h.client
        .write(
            b"POST /chunked HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n\
              5;name=value\r\nhello\r\n\
              0001\r\n \r\n\
              5\r\nworld\r\n\
              0;final\r\nX-Trailer: 1\r\nAnother: 2\r\n\r\n",
        )
        .await;
    let (id, head) = h.scheduler.head().await;
    assert_eq!(
        head.remote_addr, PEER_IP,
        "the peer's address, without its port (CGI)"
    );
    assert_eq!(
        values_of(&head.headers, "content-length"),
        [b"11".to_vec()],
        "the buffered body's exact length, stated once"
    );
    assert!(
        values_of(&head.headers, "transfer-encoding").is_empty(),
        "the chunked framing never reaches the view; extensions and trailers are dropped"
    );
    assert_eq!(h.scheduler.whole_body(id).await, b"hello world");
    h.scheduler.respond(id, 200, &[], b"done").await;
    let _ = h.client.read_response().await;
    assert!(h.events.rejections().is_empty());
}

/// The value of every header called `name` in a forwarded head, in order.
fn values_of(headers: &[(Vec<u8>, Vec<u8>)], name: &str) -> Vec<Vec<u8>> {
    headers
        .iter()
        .filter(|(field, _)| field.eq_ignore_ascii_case(name.as_bytes()))
        .map(|(_, value)| value.clone())
        .collect()
}

#[tokio::test]
async fn a_chunked_body_is_forwarded_as_a_fixed_length_request() {
    // The body is read whole before the scheduler sees anything, so its exact
    // length is stated and no framing is forwarded: the client's spelling
    // (`Chunked`) and its `TE` hop field do not reach the view.
    let mut h = Harness::start(HttpConfig::default());
    h.client
        .write(b"POST /c HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: Chunked\r\nTE: trailers\r\n\r\n3\r\nabc\r\n0\r\n\r\n")
        .await;
    let (id, head) = h.scheduler.head().await;
    assert_eq!(
        values_of(&head.headers, "content-length"),
        [b"3".to_vec()],
        "the head states the exact length, once: {:?}",
        head.headers
    );
    assert!(
        values_of(&head.headers, "transfer-encoding").is_empty(),
        "no Transfer-Encoding is forwarded: {:?}",
        head.headers
    );
    assert!(
        values_of(&head.headers, "te").is_empty(),
        "`TE` is hop-by-hop: {:?}",
        head.headers
    );
    assert_eq!(h.scheduler.whole_body(id).await, b"abc");
    h.scheduler.respond(id, 200, &[], b"done").await;
    let _ = h.client.read_response().await;
}

#[tokio::test]
async fn a_chunked_upload_with_expect_100_continue_is_answered_before_its_body_is_read() {
    let mut h = Harness::start(HttpConfig::default());
    h.client
        .write(b"POST /up HTTP/1.1\r\nHost: h\r\nExpect: 100-continue\r\nTransfer-Encoding: chunked\r\n\r\n")
        .await;
    // No body byte has been sent, and the answer is already there.
    assert_eq!(h.client.read_head().await, b"HTTP/1.1 100 Continue\r\n\r\n");
    h.client.write(b"3\r\nabc\r\n0\r\n\r\n").await;
    let (id, head) = h.scheduler.head().await;
    assert_eq!(values_of(&head.headers, "content-length"), [b"3".to_vec()]);
    assert_eq!(h.scheduler.whole_body(id).await, b"abc");
    h.scheduler.respond(id, 200, &[], b"thanks").await;
    let _ = h.client.read_response().await;
}

#[tokio::test]
async fn a_content_length_head_is_forwarded_exactly_as_it_arrived() {
    let mut h = Harness::start(HttpConfig::default());
    h.client
        .write(b"POST /l HTTP/1.1\r\nHost: h\r\nContent-Length: 3\r\nX-A: 1\r\n\r\nabc")
        .await;
    let (id, head) = h.scheduler.head().await;
    assert_eq!(
        head.headers,
        [
            (b"Host".to_vec(), b"h".to_vec()),
            (b"Content-Length".to_vec(), b"3".to_vec()),
            (b"X-A".to_vec(), b"1".to_vec()),
        ],
        "no `Transfer-Encoding` is invented for a length-framed body"
    );
    assert_eq!(h.scheduler.whole_body(id).await, b"abc");
    h.scheduler.respond(id, 200, &[], b"ok").await;
    let _ = h.client.read_response().await;
}

#[tokio::test]
async fn a_malformed_chunk_is_refused_with_400_before_the_scheduler_sees_a_head() {
    // A size line that is not hexadecimal, and a chunk whose data is not closed
    // by CRLF: both are framing errors. The body is read before the stream
    // opens, so a refusal leaves the scheduler with nothing to cancel.
    for body in [&b"zz\r\nabc\r\n0\r\n\r\n"[..], b"3\r\nabcXY0\r\n\r\n"] {
        let mut h = Harness::start(HttpConfig::default());
        h.client
            .write(b"POST / HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n")
            .await;
        h.client.write(body).await;
        assert_eq!(
            h.client.read_to_end().await,
            refusal(400, "Bad Request"),
            "body {body:?}"
        );
        assert!(
            h.scheduler.next_within(QUIET).await.is_none(),
            "a malformed body never reaches the scheduler: {body:?}"
        );
        assert_eq!(
            h.events.rejections(),
            [(400, "malformed_request".to_string())],
            "body {body:?}"
        );
    }
}

#[tokio::test]
async fn a_body_crosses_before_all_of_it_has_arrived() {
    // The memory promise: the front end does not buffer a whole upload, so the
    // first three of eight bytes are on `http.chan` already.
    let mut h = Harness::start(HttpConfig::default());
    h.client
        .write(b"POST /up HTTP/1.1\r\nHost: h\r\nContent-Length: 8\r\n\r\nabc")
        .await;
    let (id, _) = h.scheduler.head().await;
    assert_eq!(h.scheduler.body().await, b"abc");
    h.client.write(b"defgh").await;
    assert_eq!(h.scheduler.whole_body(id).await, b"defgh");
    h.scheduler.respond(id, 200, &[], b"ok").await;
    let _ = h.client.read_response().await;
}

#[tokio::test]
async fn pipelined_requests_are_answered_in_order_with_their_own_streams() {
    let mut h = Harness::start(HttpConfig::default());
    h.client
        .write(b"GET /first HTTP/1.1\r\nHost: h\r\n\r\nGET /second HTTP/1.1\r\nHost: h\r\n\r\n")
        .await;
    let (first, head) = h.scheduler.head().await;
    assert_eq!(head.target, b"/first");
    assert_eq!(h.scheduler.end().await, first);
    assert!(
        h.scheduler.next_within(QUIET).await.is_none(),
        "the second request waits for the first response"
    );
    h.scheduler
        .respond(first, 200, &[("Content-Length", "5")], b"first")
        .await;
    let (second, head) = h.scheduler.head().await;
    assert_eq!(head.target, b"/second");
    assert_ne!(first, second);
    assert_eq!(h.scheduler.end().await, second);
    h.scheduler.respond(second, 204, &[], b"").await;

    let mut all = h.client.read_response().await;
    all.extend_from_slice(&h.client.read_head().await);
    assert_eq!(
        all,
        b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nfirst\
          HTTP/1.1 204 No Content\r\n\r\n"
    );
}

#[tokio::test]
async fn a_content_length_of_zero_reads_nothing_and_sends_no_interim() {
    // `body none` at the framing layer: no body frame, and no interim answer
    // even when the client asked for one.
    let mut h = Harness::start(HttpConfig::default());
    h.client
        .write(
            b"POST /empty HTTP/1.1\r\nHost: h\r\nExpect: 100-continue\r\nContent-Length: 0\r\n\r\n",
        )
        .await;
    let (id, head) = h.scheduler.head().await;
    assert_eq!(head.method, b"POST");
    assert_eq!(h.scheduler.end().await, id, "REQ_END without a body frame");
    assert!(h.scheduler.next_within(QUIET).await.is_none());
    h.scheduler
        .respond(id, 204, &[("Content-Length", "0")], b"")
        .await;
    assert_eq!(
        h.client.read_head().await,
        b"HTTP/1.1 204 No Content\r\n\r\n",
        "no `100 Continue` first, and a 204 carries no length"
    );
}

#[tokio::test]
async fn expect_100_continue_is_answered_before_the_body_is_read() {
    let mut h = Harness::start(HttpConfig::default());
    h.client
        .write(b"POST /up HTTP/1.1\r\nHost: h\r\nExpect: 100-continue\r\nContent-Length: 3\r\n\r\n")
        .await;
    // No body byte has been sent, and the answer is already there.
    assert_eq!(h.client.read_head().await, b"HTTP/1.1 100 Continue\r\n\r\n");
    let (id, _) = h.scheduler.head().await;
    h.client.write(b"abc").await;
    assert_eq!(h.scheduler.whole_body(id).await, b"abc");
    h.scheduler.respond(id, 200, &[], b"thanks").await;
    assert_eq!(
        h.client.read_response().await,
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n6\r\nthanks\r\n0\r\n\r\n"
    );
}

//
// `body` policies at the framing layer: the front end relays, never decodes.
//

#[tokio::test]
async fn every_body_policy_crosses_the_framing_layer_verbatim() {
    // A duplicate key, a UTF-8 BOM and a lone-surrogate escape (ingress refuses
    // each one); a bad percent escape and a `+` in a form body; and every byte
    // value, which is what `raw unvalidated` is.
    let json: &[u8] = b"\xEF\xBB\xBF{\"a\":1,\"a\":2,\"b\":\"\\ud800\"}";
    let form: &[u8] = b"a=1&b=%zz&c=+d&d";
    let raw: Vec<u8> = (0..=255u8).collect();
    for (content_type, body) in [
        ("application/json", json.to_vec()),
        ("application/x-www-form-urlencoded", form.to_vec()),
        ("application/octet-stream", raw),
    ] {
        let mut request = format!(
            "POST /body HTTP/1.1\r\nHost: h\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        request.extend_from_slice(&body);
        let mut h = Harness::start(HttpConfig::default());
        h.client.write(&request).await;
        let (id, _) = h.scheduler.head().await;
        assert_eq!(h.scheduler.whole_body(id).await, body, "{content_type}");
        h.scheduler.respond(id, 200, &[], b"").await;
        assert!(h.events.all().is_empty(), "{content_type}");
    }
}

//
// Payload size limits (§8.2).
//

#[tokio::test]
async fn a_declared_or_chunked_body_over_the_limit_is_413() {
    refusal_for(
        HttpConfig {
            max_body_bytes: 10,
            ..HttpConfig::default()
        },
        b"POST / HTTP/1.1\r\nHost: h\r\nContent-Length: 11\r\n\r\n",
        413,
        "Content Too Large",
        "body_too_large",
    )
    .await;

    // A chunked body is limited as it arrives. The chunk whose size line would
    // take the body past the limit is refused right there: the client never
    // sends its data, and the answer comes back while the rest is still pending.
    // The scheduler never sees a head, so there is nothing to cancel.
    let mut h = Harness::start(HttpConfig {
        max_body_bytes: 8,
        ..HttpConfig::default()
    });
    h.client
        .write(b"POST / HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n10\r\n")
        .await;
    assert_eq!(
        h.client.read_to_end().await,
        refusal(413, "Content Too Large")
    );
    assert!(
        h.scheduler.next_within(QUIET).await.is_none(),
        "an over-limit body never reaches the scheduler"
    );
    assert_eq!(h.events.rejections(), [(413, "body_too_large".to_string())]);

    // The running total is what counts: the first chunk fits, and the second,
    // declared at 600 bytes, would take the body to 1200 of a 1024-byte limit.
    let mut h = Harness::start(HttpConfig {
        max_body_bytes: 1024,
        ..HttpConfig::default()
    });
    h.client
        .write(b"POST / HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n258\r\n")
        .await;
    h.client.write(&[b'a'; 600]).await;
    h.client.write(b"\r\n258\r\n").await;
    assert_eq!(
        h.client.read_to_end().await,
        refusal(413, "Content Too Large"),
        "refused at the second size line, before its data"
    );
    assert!(h.scheduler.next_within(QUIET).await.is_none());

    // A declared size no body can meet is refused at once, however small the
    // data that follows it would be.
    let mut h = Harness::start(HttpConfig::default());
    h.client
        .write(b"POST / HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\nFFFFFFFFFF\r\n")
        .await;
    assert_eq!(
        h.client.read_to_end().await,
        refusal(413, "Content Too Large")
    );
    assert!(h.scheduler.next_within(QUIET).await.is_none());
}

#[tokio::test]
async fn a_slow_chunked_sender_is_cut_off_at_body_timeout_measured_from_the_head() {
    // Every chunk arrives well inside `keepalive_timeout`, so only the body's
    // total deadline can end the upload. It must end it, counted from the head:
    // a deadline reset by each chunk would let the trickle run on.
    let mut h = Harness::start(HttpConfig {
        body_timeout: Duration::from_millis(300),
        keepalive_timeout: Duration::from_secs(5),
        ..HttpConfig::default()
    });
    h.client
        .write(b"POST / HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n")
        .await;
    let started = Instant::now();
    let mut closed = false;
    for _ in 0..200 {
        if h.client.io.write_all(b"1\r\nx\r\n").await.is_err() {
            closed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    assert!(closed, "the server stopped reading the trickle");
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "the deadline is body_timeout, not the trickle: {:?}",
        started.elapsed()
    );
    assert_eq!(
        h.client.read_to_end().await,
        refusal(408, "Request Timeout")
    );
    assert!(h.scheduler.next_within(QUIET).await.is_none());
    assert_eq!(h.events.rejections(), [(408, "body_timeout".to_string())]);
}

#[tokio::test]
async fn a_client_that_goes_away_or_goes_quiet_mid_chunked_body_sends_nothing_to_the_scheduler() {
    // Nothing was forwarded, so there is no stream to cancel and no answer to send.
    let mut h = Harness::start(HttpConfig::default());
    h.client
        .write(b"POST / HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n")
        .await;
    drop(h.client);
    assert!(
        h.scheduler.next_within(QUIET).await.is_none(),
        "a client that vanished mid-body reaches no scheduler"
    );
    assert!(h.events.rejections().is_empty());

    // The same when it goes quiet for `keepalive_timeout`: closed, not answered.
    let mut h = Harness::start(HttpConfig {
        keepalive_timeout: Duration::from_millis(60),
        ..HttpConfig::default()
    });
    h.client
        .write(b"POST / HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n")
        .await;
    assert_eq!(
        h.client.read_within(Duration::from_secs(2)).await,
        Some(Vec::new())
    );
    assert!(h.scheduler.next_within(QUIET).await.is_none());
    assert!(h.events.rejections().is_empty());
}

//
// Client disconnects, and the two timeouts that end a request (§3.1, §8.2).
//

#[tokio::test]
async fn a_client_that_goes_away_or_quiet_mid_body_cancels_the_stream() {
    // A client that vanishes.
    let mut h = Harness::start(HttpConfig::default());
    h.client
        .write(b"POST / HTTP/1.1\r\nHost: h\r\nContent-Length: 10\r\n\r\nabc")
        .await;
    let (id, _) = h.scheduler.head().await;
    assert_eq!(h.scheduler.body().await, b"abc");
    drop(h.client);
    assert_eq!(h.scheduler.cancel().await, id);
    assert!(h.scheduler.next_within(QUIET).await.is_none());

    // ... and one that stops sending, which is treated as gone: no answer.
    let mut h = Harness::start(HttpConfig {
        keepalive_timeout: Duration::from_millis(60),
        ..HttpConfig::default()
    });
    h.client
        .write(b"POST / HTTP/1.1\r\nHost: h\r\nContent-Length: 10\r\n\r\nabc")
        .await;
    let (id, _) = h.scheduler.head().await;
    assert_eq!(h.scheduler.body().await, b"abc");
    assert_eq!(h.scheduler.cancel().await, id);
    assert_eq!(
        h.client.read_within(Duration::from_secs(2)).await,
        Some(Vec::new())
    );
    assert!(h.events.rejections().is_empty());
}

#[tokio::test]
async fn a_body_that_cannot_finish_in_body_timeout_is_408_and_cancelled() {
    // The total deadline fires even though no single wait looked idle.
    let mut h = Harness::start(HttpConfig {
        body_timeout: Duration::from_millis(120),
        keepalive_timeout: Duration::from_secs(30),
        ..HttpConfig::default()
    });
    h.client
        .write(b"POST /slow HTTP/1.1\r\nHost: h\r\nContent-Length: 10\r\n\r\nabc")
        .await;
    let (id, _) = h.scheduler.head().await;
    assert_eq!(h.scheduler.body().await, b"abc");
    assert_eq!(
        h.client.read_to_end().await,
        refusal(408, "Request Timeout"),
        "an upload that cannot finish in time is refused"
    );
    assert_eq!(h.scheduler.until_cancelled().await, id);
    assert_eq!(h.events.rejections(), [(408, "body_timeout".to_string())]);
}

#[tokio::test]
async fn a_head_over_the_limit_is_431_and_a_stalled_head_is_408() {
    let mut request = b"GET / HTTP/1.1\r\nHost: h\r\n".to_vec();
    for index in 0..10 {
        request.extend_from_slice(format!("X-Pad-{index}: {}\r\n", "p".repeat(20)).as_bytes());
    }
    request.extend_from_slice(b"\r\n");
    refusal_for(
        HttpConfig {
            max_header_bytes: 128,
            ..HttpConfig::default()
        },
        &request,
        431,
        "Request Header Fields Too Large",
        "header_too_large",
    )
    .await;

    // A head that never terminates is answered rather than waited on forever.
    let mut h = Harness::start(HttpConfig {
        header_timeout: Duration::from_millis(60),
        ..HttpConfig::default()
    });
    h.client.write(b"GET / HTTP/1.1\r\nHost: h\r\n").await;
    assert_eq!(
        h.client.read_to_end().await,
        refusal(408, "Request Timeout")
    );
    assert_eq!(h.events.rejections(), [(408, "header_timeout".to_string())]);
    assert!(h.scheduler.next_within(QUIET).await.is_none());
}

#[tokio::test]
async fn an_expectation_other_than_100_continue_is_417() {
    refusal_for(
        HttpConfig::default(),
        b"POST / HTTP/1.1\r\nHost: h\r\nExpect: 200-ok\r\nContent-Length: 1\r\n\r\n",
        417,
        "Expectation Failed",
        "expect_unsupported",
    )
    .await;
}

//
// Request smuggling, protocol upgrades and targets the front end cannot route.
//

#[tokio::test]
async fn request_framing_headers_are_refused() {
    refusal_for(
        HttpConfig::default(),
        b"POST / HTTP/1.1\r\nHost: h\r\nContent-Length: 5\r\nTransfer-Encoding: chunked\r\n\r\n",
        400,
        "Bad Request",
        "content_length_conflict",
    )
    .await;
    for value in ["", "-1", "abc", "1 2"] {
        let request = format!("POST / HTTP/1.1\r\nHost: h\r\nContent-Length: {value}\r\n\r\n");
        refusal_for(
            HttpConfig::default(),
            request.as_bytes(),
            400,
            "Bad Request",
            "invalid_content_length",
        )
        .await;
    }
    refusal_for(
        HttpConfig::default(),
        b"POST / HTTP/1.1\r\nHost: h\r\nContent-Length: 5\r\nContent-Length: 5\r\n\r\n",
        400,
        "Bad Request",
        "duplicate_content_length",
    )
    .await;
    for value in ["gzip", "identity", "chunked, gzip"] {
        let request = format!("POST / HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: {value}\r\n\r\n");
        refusal_for(
            HttpConfig::default(),
            request.as_bytes(),
            501,
            "Not Implemented",
            "transfer_encoding_unsupported",
        )
        .await;
    }
    refusal_for(
        HttpConfig::default(),
        b"POST / HTTP/1.0\r\nContent-Length: 0\r\nTransfer-Encoding: chunked\r\n\r\n",
        400,
        "Bad Request",
        "transfer_encoding_on_http_1_0",
    )
    .await;
}

#[tokio::test]
async fn an_obsolete_line_fold_in_the_head_is_refused() {
    // RFC 9112 §5.2 retires obs-fold. A continuation line is a second way to
    // hide a framing header from the peer in front of us, so it is refused
    // rather than joined: a folded `Transfer-Encoding` must not reach a view.
    for request in [
        &b"POST / HTTP/1.1\r\nHost: h\r\nX-Folded: one\r\n two\r\nContent-Length: 0\r\n\r\n"[..],
        b"POST / HTTP/1.1\r\nHost: h\r\nContent-Length: 5\r\nTransfer-Encoding:\r\n chunked\r\n\r\n",
    ] {
        refusal_for(
            HttpConfig::default(),
            request,
            400,
            "Bad Request",
            "malformed_request",
        )
        .await;
    }
}

#[tokio::test]
async fn an_h2c_upgrade_a_connect_or_a_non_origin_target_is_refused() {
    // `h2c` is still an unsupported upgrade. `websocket` is a handshake now
    // (ADR-0018 point 8), so a bare one is refused as a handshake: without its
    // version it is a `400` (RFC 6455 §4.2.1), and tests/websocket.rs covers the
    // rest.
    refusal_for(
        HttpConfig::default(),
        b"GET / HTTP/1.1\r\nHost: h\r\nConnection: Upgrade\r\nUpgrade: h2c\r\n\r\n",
        501,
        "Not Implemented",
        "upgrade_unsupported",
    )
    .await;
    refusal_for(
        HttpConfig::default(),
        b"GET / HTTP/1.1\r\nHost: h\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n",
        400,
        "Bad Request",
        "missing_websocket_version",
    )
    .await;
    refusal_for(
        HttpConfig::default(),
        b"CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\n",
        501,
        "Not Implemented",
        "connect_unsupported",
    )
    .await;
    // Absolute form, authority form and a bare word: only origin form routes.
    for (request, reason) in [
        (
            &b"GET http://example.com/x HTTP/1.1\r\nHost: h\r\n\r\n"[..],
            "absolute_form_target",
        ),
        (
            b"GET example.com:443 HTTP/1.1\r\nHost: h\r\n\r\n",
            "absolute_form_target",
        ),
        (b"GET foo HTTP/1.1\r\nHost: h\r\n\r\n", "invalid_target"),
        (
            b"POST * HTTP/1.1\r\nHost: h\r\nContent-Length: 0\r\n\r\n",
            "invalid_target",
        ),
    ] {
        refusal_for(HttpConfig::default(), request, 400, "Bad Request", reason).await;
    }
    // ... while `OPTIONS *` is defined, and is forwarded as it is.
    let mut h = Harness::start(HttpConfig::default());
    h.client
        .write(b"OPTIONS * HTTP/1.1\r\nHost: h\r\n\r\n")
        .await;
    let (id, head) = h.scheduler.head().await;
    assert_eq!(head.method, b"OPTIONS");
    assert_eq!(head.target, b"*");
    assert_eq!(h.scheduler.end().await, id);
    h.scheduler.respond(id, 204, &[], b"").await;
    let _ = h.client.read_head().await;
}

#[tokio::test]
async fn http_2_and_a_bare_lf_in_the_head_are_refused() {
    for request in [
        &b"GET / HTTP/2.0\r\nHost: h\r\n\r\n"[..],
        b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n",
    ] {
        refusal_for(
            HttpConfig::default(),
            request,
            505,
            "HTTP Version Not Supported",
            "version_unsupported",
        )
        .await;
    }
    for request in [
        &b"GET / HTTP/1.1\nHost: h\r\n\r\n"[..],
        b"GET / HTTP/1.1\r\nHost: h\nAccept: */*\r\n\r\n",
        b"GET / HTTP/1.1\r\nHost: h\r\n\n",
    ] {
        refusal_for(
            HttpConfig::default(),
            request,
            400,
            "Bad Request",
            "malformed_request",
        )
        .await;
    }
}

#[tokio::test]
async fn http_1_1_needs_exactly_one_usable_host() {
    for (request, reason) in [
        (&b"GET / HTTP/1.1\r\n\r\n"[..], "missing_host"),
        (b"GET / HTTP/1.1\r\nHost: a b\r\n\r\n", "invalid_host"),
        (
            b"GET / HTTP/1.1\r\nHost: a\r\nHost: b\r\n\r\n",
            "duplicate_host",
        ),
    ] {
        refusal_for(HttpConfig::default(), request, 400, "Bad Request", reason).await;
    }
}

//
// The accept loop's connection cap, and what an event may never carry.
//

#[tokio::test]
async fn connections_over_the_cap_are_answered_with_503() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("address");
    let (http_chan, scheduler_chan) = UnixStream::pair().expect("socketpair");
    let events = Events::default();
    let server = Arc::new(Server::new(
        http_chan,
        HttpConfig {
            max_connections: 1,
            ..HttpConfig::default()
        },
        events.emit(),
    ));
    let serving = Arc::clone(&server);
    let task = tokio::spawn(async move { serving.run(TcpAcceptor::new(listener)).await });
    let mut scheduler = Scheduler::new(scheduler_chan);

    // The first connection stays open after one request.
    let mut first = Client::new(TcpStream::connect(addr).await.expect("connect"));
    first.write(b"GET / HTTP/1.1\r\nHost: h\r\n\r\n").await;
    let (id, _) = scheduler.head().await;
    assert_eq!(scheduler.end().await, id);
    scheduler
        .respond(id, 200, &[("Content-Length", "3")], b"one")
        .await;
    let _ = first.read_response().await;

    // The second is answered without ever touching `http.chan`.
    let mut second = Client::new(TcpStream::connect(addr).await.expect("connect"));
    second.write(b"GET / HTTP/1.1\r\nHost: h\r\n\r\n").await;
    assert_eq!(
        second.read_to_end().await,
        b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    assert!(scheduler.next_within(QUIET).await.is_none());
    let rejections = events.rejections();
    assert_eq!(rejections, [(503, "too_many_connections".to_string())]);

    // The first connection is unaffected, which is the point of answering.
    first.write(b"GET /again HTTP/1.1\r\nHost: h\r\n\r\n").await;
    let (id, _) = scheduler.head().await;
    assert_eq!(scheduler.end().await, id);
    scheduler.respond(id, 204, &[], b"").await;
    let _ = first.read_head().await;
    task.abort();
}

#[tokio::test]
async fn a_chunked_upload_still_being_buffered_counts_against_the_connection_cap() {
    // A connection holding a half-read chunked body is a live connection: the
    // cap counts it, so the next one is answered `503` while it is buffering.
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("address");
    let (http_chan, scheduler_chan) = UnixStream::pair().expect("socketpair");
    let events = Events::default();
    let server = Arc::new(Server::new(
        http_chan,
        HttpConfig {
            max_connections: 1,
            ..HttpConfig::default()
        },
        events.emit(),
    ));
    let serving = Arc::clone(&server);
    let task = tokio::spawn(async move { serving.run(TcpAcceptor::new(listener)).await });
    let mut scheduler = Scheduler::new(scheduler_chan);

    let mut first = Client::new(TcpStream::connect(addr).await.expect("connect"));
    first
        .write(b"POST /up HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nab")
        .await;
    assert!(
        scheduler.next_within(QUIET).await.is_none(),
        "nothing reaches the scheduler while the body is buffered"
    );

    let mut second = Client::new(TcpStream::connect(addr).await.expect("connect"));
    second.write(b"GET / HTTP/1.1\r\nHost: h\r\n\r\n").await;
    assert_eq!(
        second.read_to_end().await,
        b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    assert_eq!(
        events.rejections(),
        [(503, "too_many_connections".to_string())]
    );

    // The buffering upload completes, and the scheduler gets it whole.
    first.write(b"c\r\n0\r\n\r\n").await;
    let (id, head) = scheduler.head().await;
    assert_eq!(values_of(&head.headers, "content-length"), [b"3".to_vec()]);
    assert_eq!(scheduler.whole_body(id).await, b"abc");
    scheduler.respond(id, 204, &[], b"").await;
    let _ = first.read_head().await;
    task.abort();
}

#[tokio::test]
async fn a_rejection_event_carries_no_header_a_target_or_a_body() {
    let mut h = Harness::start(HttpConfig::default());
    h.client
        .write(
            b"POST /secret?token=abc HTTP/1.1\r\nHost: h\r\nAuthorization: Bearer hunter2\r\n\
              Content-Length: 3\r\nTransfer-Encoding: chunked\r\n\r\n",
        )
        .await;
    assert_eq!(h.client.read_to_end().await, refusal(400, "Bad Request"));
    let events = h.events.all();
    assert_eq!(events.len(), 1);
    let encoded = encode_json(&events[0]);
    for needle in [
        "secret",
        "token",
        "abc",
        "hunter2",
        "Authorization",
        "content-length",
        "chunked",
    ] {
        assert!(!encoded.contains(needle), "{needle:?} leaked: {encoded}");
    }
    assert!(encoded.contains("\"http.rejected\""), "{encoded}");
    assert!(encoded.contains("400"), "{encoded}");
}

//
// Chunked bodies: the forwarded length, what follows a body, and the budget.
//

/// A chunked `POST` head, to be followed by its chunks.
const CHUNKED_HEAD: &[u8] = b"POST /up HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n";

/// One chunk of `data`, its size line and terminator included.
fn one_chunk(data: &[u8]) -> Vec<u8> {
    let mut out = format!("{:x}\r\n", data.len()).into_bytes();
    out.extend_from_slice(data);
    out.extend_from_slice(b"\r\n");
    out
}

/// Writes `bytes`, ignoring a failed write: a refused upload may close while the
/// client is still sending its body.
async fn send_all<IO: AsyncWrite + Unpin>(client: &mut Client<IO>, bytes: &[u8]) {
    let _ = client.io.write_all(bytes).await;
}

/// Whether the budget reaches `bytes` held within two seconds.
async fn settles_at(budget: &BufferBudget, bytes: usize) -> bool {
    let deadline = Instant::now() + Duration::from_secs(2);
    while budget.held() != bytes {
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    true
}

/// A front end on a real loopback socket, its buffer budget injected by the test.
struct Loopback {
    addr: std::net::SocketAddr,
    scheduler: Scheduler,
    budget: Arc<BufferBudget>,
    task: JoinHandle<Result<(), HttpError>>,
}

impl Loopback {
    async fn start(cfg: HttpConfig, capacity: usize) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("address");
        let (http_chan, scheduler_chan) = UnixStream::pair().expect("socketpair");
        let budget = BufferBudget::new(capacity);
        let server = Arc::new(Server::with_budget(
            http_chan,
            cfg,
            Events::default().emit(),
            Arc::clone(&budget),
        ));
        let task = tokio::spawn(async move { server.run(TcpAcceptor::new(listener)).await });
        Self {
            addr,
            scheduler: Scheduler::new(scheduler_chan),
            budget,
            task,
        }
    }

    async fn connect(&self) -> Client<TcpStream> {
        Client::new(TcpStream::connect(self.addr).await.expect("connect"))
    }
}

impl Drop for Loopback {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[tokio::test]
async fn a_content_length_named_in_connection_is_forwarded_exactly_once() {
    // `Connection` may name any field, `Content-Length` included. The length is
    // still the body's, so it is stated exactly once: not lost, not repeated.
    let mut h = Harness::start(HttpConfig::default());
    h.client
        .write(b"POST /c HTTP/1.1\r\nHost: h\r\nContent-Length: 5\r\nConnection: Content-Length\r\n\r\nhello")
        .await;
    let (id, head) = h.scheduler.head().await;
    assert_eq!(
        values_of(&head.headers, "content-length"),
        [b"5".to_vec()],
        "{:?}",
        head.headers
    );
    assert_eq!(h.scheduler.whole_body(id).await, b"hello");
    h.scheduler.respond(id, 200, &[], b"ok").await;
    let _ = h.client.read_response().await;

    let mut h = Harness::start(HttpConfig::default());
    h.client
        .write(b"POST /c HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\nConnection: Content-Length\r\n\r\n5\r\nhello\r\n0\r\n\r\n")
        .await;
    let (id, head) = h.scheduler.head().await;
    assert_eq!(
        values_of(&head.headers, "content-length"),
        [b"5".to_vec()],
        "{:?}",
        head.headers
    );
    assert!(values_of(&head.headers, "transfer-encoding").is_empty());
    assert_eq!(h.scheduler.whole_body(id).await, b"hello");
    h.scheduler.respond(id, 200, &[], b"ok").await;
    let _ = h.client.read_response().await;
}

#[tokio::test]
async fn the_request_after_a_chunked_body_in_the_same_write_is_its_own_ordered_stream() {
    let mut h = Harness::start(HttpConfig::default());
    h.client
        .write(b"POST /first HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\nGET /second HTTP/1.1\r\nHost: h\r\n\r\n")
        .await;
    let (first, head) = h.scheduler.head().await;
    assert_eq!(head.target, b"/first");
    assert_eq!(h.scheduler.whole_body(first).await, b"abc");
    assert!(
        h.scheduler.next_within(QUIET).await.is_none(),
        "the second request waits for the first response"
    );
    h.scheduler
        .respond(first, 200, &[("Content-Length", "2")], b"ok")
        .await;
    let (second, head) = h.scheduler.head().await;
    assert_eq!(head.target, b"/second");
    assert_ne!(first, second);
    assert_eq!(h.scheduler.end().await, second);
    h.scheduler.respond(second, 204, &[], b"").await;

    let mut all = h.client.read_response().await;
    all.extend_from_slice(&h.client.read_head().await);
    assert_eq!(
        all,
        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nokHTTP/1.1 204 No Content\r\n\r\n"
    );
}

#[tokio::test]
async fn a_connection_carries_a_request_after_a_chunked_body() {
    let mut h = Harness::start(HttpConfig::default());
    h.client
        .write(b"POST /a HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n")
        .await;
    let (id, _) = h.scheduler.head().await;
    assert_eq!(h.scheduler.whole_body(id).await, b"abc");
    h.scheduler
        .respond(id, 200, &[("Content-Length", "2")], b"ok")
        .await;
    assert_eq!(
        h.client.read_response().await,
        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok"
    );

    h.client.write(b"GET /b HTTP/1.1\r\nHost: h\r\n\r\n").await;
    let (id, head) = h.scheduler.head().await;
    assert_eq!(head.target, b"/b");
    assert_eq!(h.scheduler.end().await, id);
    h.scheduler.respond(id, 204, &[], b"").await;
    assert_eq!(
        h.client.read_head().await,
        b"HTTP/1.1 204 No Content\r\n\r\n"
    );
}

#[tokio::test]
async fn sixteen_slow_chunked_senders_never_hold_more_than_the_budget() {
    // Each sender needs a whole 16 KiB chunk before it can be kept, and the budget
    // holds four of them. Every sender sends its chunk and then goes quiet, so
    // what the budget holds stays held: the rest must be refused, not queued.
    const CAPACITY: usize = 64 * 1024;
    const CHUNK: usize = 16 * 1024;
    let mut lb = Loopback::start(HttpConfig::default(), CAPACITY).await;
    let data = vec![b'a'; CHUNK];
    let mut senders = Vec::new();
    for _ in 0..16 {
        let mut client = lb.connect().await;
        let mut upload = CHUNKED_HEAD.to_vec();
        upload.extend(one_chunk(&data));
        send_all(&mut client, &upload).await;
        senders.push(client);
    }

    let (mut stalled, mut refused) = (0, 0);
    for client in &mut senders {
        match client.read_within(Duration::from_millis(300)).await {
            None => stalled += 1,
            Some(answer) => {
                assert!(
                    answer.starts_with(b"HTTP/1.1 503 "),
                    "{}",
                    String::from_utf8_lossy(&answer)
                );
                assert!(
                    answer
                        .windows(b"Retry-After: 5\r\n".len())
                        .any(|window| window == b"Retry-After: 5\r\n"),
                    "the refusal says when to come back: {}",
                    String::from_utf8_lossy(&answer)
                );
                refused += 1;
            }
        }
    }
    assert_eq!(stalled + refused, 16);
    assert!(
        stalled <= CAPACITY / CHUNK,
        "{stalled} uploads hold more than the budget allows"
    );
    assert!(refused >= 16 - CAPACITY / CHUNK, "refused {refused}");
    assert!(lb.budget.held() <= CAPACITY);
    assert!(
        settles_at(&lb.budget, stalled * CHUNK).await,
        "the budget holds exactly the chunks still in flight: {}",
        lb.budget.held()
    );

    // Nothing was forwarded, and hanging up gives every byte back.
    assert!(lb.scheduler.next_within(QUIET).await.is_none());
    drop(senders);
    assert!(
        settles_at(&lb.budget, 0).await,
        "released when the uploads go"
    );
}

#[tokio::test]
async fn a_mid_body_disconnect_gives_its_bytes_back_to_the_budget() {
    const CAPACITY: usize = 64 * 1024;
    let mut lb = Loopback::start(HttpConfig::default(), CAPACITY).await;
    let mut stalled = lb.connect().await;
    let mut upload = CHUNKED_HEAD.to_vec();
    upload.extend(one_chunk(&vec![b'a'; 32 * 1024]));
    send_all(&mut stalled, &upload).await;
    assert!(
        settles_at(&lb.budget, 32 * 1024).await,
        "{}",
        lb.budget.held()
    );

    // A full-budget upload cannot fit beside the first one.
    let mut needy = lb.connect().await;
    let mut whole = CHUNKED_HEAD.to_vec();
    whole.extend(one_chunk(&vec![b'b'; CAPACITY]));
    whole.extend_from_slice(b"0\r\n\r\n");
    send_all(&mut needy, &whole).await;
    let answer = needy
        .read_within(Duration::from_secs(2))
        .await
        .unwrap_or_default();
    assert!(
        answer.starts_with(b"HTTP/1.1 503 "),
        "{}",
        String::from_utf8_lossy(&answer)
    );

    // The client hangs up mid-body: its bytes come back, and the full-budget
    // upload now completes and reaches the scheduler whole.
    drop(stalled);
    assert!(settles_at(&lb.budget, 0).await, "{}", lb.budget.held());
    let mut retry = lb.connect().await;
    send_all(&mut retry, &whole).await;
    let (id, head) = lb.scheduler.head().await;
    assert_eq!(
        values_of(&head.headers, "content-length"),
        [CAPACITY.to_string().into_bytes()]
    );
    assert_eq!(lb.scheduler.whole_body(id).await.len(), CAPACITY);
    assert!(settles_at(&lb.budget, 0).await);
}

#[tokio::test]
async fn a_body_that_times_out_gives_its_bytes_back_to_the_budget() {
    const CAPACITY: usize = 64 * 1024;
    let cfg = HttpConfig {
        body_timeout: Duration::from_millis(250),
        keepalive_timeout: Duration::from_secs(5),
        ..HttpConfig::default()
    };
    let mut lb = Loopback::start(cfg, CAPACITY).await;
    let mut stalled = lb.connect().await;
    let mut upload = CHUNKED_HEAD.to_vec();
    upload.extend(one_chunk(&vec![b'a'; 32 * 1024]));
    send_all(&mut stalled, &upload).await;
    let answer = stalled
        .read_within(Duration::from_secs(2))
        .await
        .unwrap_or_default();
    assert!(
        answer.starts_with(b"HTTP/1.1 408 "),
        "{}",
        String::from_utf8_lossy(&answer)
    );
    assert!(settles_at(&lb.budget, 0).await, "{}", lb.budget.held());

    let mut whole = lb.connect().await;
    let mut upload = CHUNKED_HEAD.to_vec();
    upload.extend(one_chunk(&vec![b'b'; CAPACITY]));
    upload.extend_from_slice(b"0\r\n\r\n");
    send_all(&mut whole, &upload).await;
    let (id, _) = lb.scheduler.head().await;
    assert_eq!(lb.scheduler.whole_body(id).await.len(), CAPACITY);
}

#[tokio::test]
async fn a_refused_body_gives_its_bytes_back_to_the_budget() {
    const CAPACITY: usize = 64 * 1024;
    // A malformed chunk after 32 KiB of valid body: a `400`, and the 32 KiB return.
    let lb = Loopback::start(HttpConfig::default(), CAPACITY).await;
    let mut bad = lb.connect().await;
    let mut upload = CHUNKED_HEAD.to_vec();
    upload.extend(one_chunk(&vec![b'a'; 32 * 1024]));
    upload.extend_from_slice(b"zz\r\n");
    send_all(&mut bad, &upload).await;
    let answer = bad
        .read_within(Duration::from_secs(2))
        .await
        .unwrap_or_default();
    assert!(
        answer.starts_with(b"HTTP/1.1 400 "),
        "{}",
        String::from_utf8_lossy(&answer)
    );
    assert!(settles_at(&lb.budget, 0).await, "{}", lb.budget.held());

    // A body past `max_body_bytes`: the chunk that would take it there is refused
    // at its size line, and the 32 KiB already held come back.
    let cfg = HttpConfig {
        max_body_bytes: 48 * 1024,
        ..HttpConfig::default()
    };
    let mut lb = Loopback::start(cfg, CAPACITY).await;
    let mut over = lb.connect().await;
    let mut upload = CHUNKED_HEAD.to_vec();
    upload.extend(one_chunk(&vec![b'a'; 32 * 1024]));
    upload.extend_from_slice(b"8000\r\n");
    send_all(&mut over, &upload).await;
    let answer = over
        .read_within(Duration::from_secs(2))
        .await
        .unwrap_or_default();
    assert!(
        answer.starts_with(b"HTTP/1.1 413 "),
        "{}",
        String::from_utf8_lossy(&answer)
    );
    assert!(settles_at(&lb.budget, 0).await, "{}", lb.budget.held());

    let mut fits = lb.connect().await;
    let mut upload = CHUNKED_HEAD.to_vec();
    upload.extend(one_chunk(&vec![b'c'; 40 * 1024]));
    upload.extend_from_slice(b"0\r\n\r\n");
    send_all(&mut fits, &upload).await;
    let (id, _) = lb.scheduler.head().await;
    assert_eq!(lb.scheduler.whole_body(id).await.len(), 40 * 1024);
}

#[tokio::test]
async fn ordinary_uploads_are_unaffected_by_a_small_budget() {
    // A fixed-length body never touches the budget, however large it is; and an
    // ordinary chunked body of three chunks is forwarded whole, then given back.
    const CAPACITY: usize = 64 * 1024;
    let mut lb = Loopback::start(HttpConfig::default(), CAPACITY).await;
    let body = vec![b's'; 200 * 1024];
    let mut sized = lb.connect().await;
    let mut upload = format!(
        "POST /s HTTP/1.1\r\nHost: h\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    upload.extend_from_slice(&body);
    send_all(&mut sized, &upload).await;
    let (id, head) = lb.scheduler.head().await;
    assert_eq!(
        values_of(&head.headers, "content-length"),
        [body.len().to_string().into_bytes()]
    );
    assert_eq!(lb.scheduler.whole_body(id).await.len(), body.len());
    assert_eq!(lb.budget.held(), 0);

    let mut small = lb.connect().await;
    let mut upload = CHUNKED_HEAD.to_vec();
    upload.extend(one_chunk(b"abc"));
    upload.extend(one_chunk(b"defg"));
    upload.extend_from_slice(b"0\r\n\r\n");
    send_all(&mut small, &upload).await;
    let (id, head) = lb.scheduler.head().await;
    assert_eq!(values_of(&head.headers, "content-length"), [b"7".to_vec()]);
    assert_eq!(lb.scheduler.whole_body(id).await, b"abcdefg");
    // The copy kept for a re-send holds its share until the answer starts (#545), so
    // the share is given back once the response head has gone out.
    lb.scheduler
        .respond(id, 200, &[("Content-Length", "0")], b"")
        .await;
    assert!(small.read_response().await.starts_with(b"HTTP/1.1 200 "));
    assert!(settles_at(&lb.budget, 0).await);
}

#[tokio::test]
async fn an_early_answer_gives_the_budget_back_before_the_response_is_relayed() {
    // A 1.5 MiB chunked body. The front end forwards the initial 1 MiB of credit
    // and then waits for more; the scheduler answers instead. The rest of the body
    // must leave the budget then, not when the client has read the response, which
    // this client does not start to do until the budget is checked.
    const CAPACITY: usize = 2 * 1024 * 1024;
    const BODY: usize = 1536 * 1024;
    const WINDOW: usize = 1024 * 1024;
    let budget = BufferBudget::new(CAPACITY);
    let mut h = Harness::start_budgeted(HttpConfig::default(), Arc::clone(&budget));
    let mut upload = CHUNKED_HEAD.to_vec();
    upload.extend(one_chunk(&vec![b'a'; BODY]));
    upload.extend_from_slice(b"0\r\n\r\n");
    h.client.write(&upload).await;

    let (id, head) = h.scheduler.head().await;
    assert_eq!(
        values_of(&head.headers, "content-length"),
        [BODY.to_string().into_bytes()]
    );
    let mut received = 0;
    while received < WINDOW {
        received += h.scheduler.body().await.len();
    }
    assert_eq!(received, WINDOW, "exactly the initial credit is forwarded");
    assert!(
        settles_at(&budget, BODY - WINDOW).await,
        "the rest of the body is held while the upload waits: {}",
        budget.held()
    );

    // The answer comes now: a 2 MB response in two frames, which this client
    // will not read until the budget has been checked.
    let head_frame = RespHead {
        status: 200,
        reason: Vec::new(),
        headers: vec![(b"Content-Length".to_vec(), b"2000000".to_vec())],
    };
    h.scheduler.send(id, &Frame::RespHead(head_frame)).await;
    h.scheduler
        .send(id, &Frame::RespBody(vec![b'r'; 1_000_000]))
        .await;
    h.scheduler
        .send(id, &Frame::RespBody(vec![b'r'; 1_000_000]))
        .await;
    h.scheduler.send(id, &Frame::RespEnd).await;

    assert!(
        settles_at(&budget, 0).await,
        "relaying a response the client has not read yet holds no budget: {}",
        budget.held()
    );
    let answer = h.client.read_to_end().await;
    assert!(answer.starts_with(b"HTTP/1.1 200 OK\r\n"));
    assert!(answer.len() >= 2_000_000, "the whole response arrives");
}

#[tokio::test]
async fn a_body_larger_than_the_whole_budget_is_413_not_a_retryable_503() {
    // No amount of waiting makes a 128 KiB body fit a 64 KiB budget: it is refused
    // as too large, so the client does not come back for it.
    let lb = Loopback::start(HttpConfig::default(), 64 * 1024).await;
    let mut client = lb.connect().await;
    let mut upload = CHUNKED_HEAD.to_vec();
    upload.extend(one_chunk(&vec![b'a'; 128 * 1024]));
    upload.extend_from_slice(b"0\r\n\r\n");
    send_all(&mut client, &upload).await;
    let answer = client
        .read_within(Duration::from_secs(2))
        .await
        .unwrap_or_default();
    assert!(
        answer.starts_with(b"HTTP/1.1 413 "),
        "{}",
        String::from_utf8_lossy(&answer)
    );
}

#[tokio::test]
async fn a_refused_upload_still_delivers_its_status_while_the_client_is_mid_body() {
    // The chunk size line is refused at once, but the client has a megabyte of
    // data behind it. Closing with that unread would reset the connection and
    // could lose the 413; lingering reads it out first, so the status arrives.
    let cfg = HttpConfig {
        max_body_bytes: 8,
        ..HttpConfig::default()
    };
    let lb = Loopback::start(cfg, 64 * 1024).await;
    let mut client = lb.connect().await;
    let mut upload = CHUNKED_HEAD.to_vec();
    upload.extend_from_slice(b"10\r\n");
    upload.extend(vec![b'x'; 32 * 1024 * 1024]);
    // Far more than the socket buffers hold, so the client is still writing when
    // the refusal goes out: the megabytes are read out, not reset, and the write
    // completes. Without the lingering close the server resets the connection
    // mid-write, and this write fails.
    let written = client.io.write_all(&upload).await;
    assert!(
        written.is_ok(),
        "the upload was read to its end: {written:?}"
    );
    let answer = client
        .read_within(Duration::from_secs(2))
        .await
        .unwrap_or_default();
    assert!(
        answer.starts_with(b"HTTP/1.1 413 "),
        "{}",
        String::from_utf8_lossy(&answer)
    );
}

//
// #545: a request the scheduler hands back (`Frame::Retry`) during a reload. A
// kept request is sent again to the replacement, whole; a streamed one, or one the
// wait has run out on, is answered `503` with `Retry-After` by the front end.
//

/// A plain `GET` handed back is sent again, and the replacement's answer is relayed.
#[tokio::test]
async fn a_request_handed_back_is_sent_again_and_answered_by_the_replacement() {
    let mut h = Harness::start(HttpConfig::default());
    h.client
        .write(b"GET /again HTTP/1.1\r\nHost: a\r\n\r\n")
        .await;
    let (id, first) = h.scheduler.head().await;
    assert_eq!(first.target, b"/again");
    h.scheduler.end().await;

    // The scheduler is being replaced and hands the request back unserved.
    h.scheduler.send(id, &Frame::Retry { wait_ms: 5_000 }).await;
    let (again, head) = h.scheduler.head().await;
    assert_eq!(again, id, "the same stream carries the request again");
    assert_eq!(head.target, b"/again");
    h.scheduler.end().await;

    h.scheduler
        .respond(id, 200, &[("Content-Length", "2")], b"ok")
        .await;
    let answer = h.client.read_response().await;
    assert!(
        answer.starts_with(b"HTTP/1.1 200 "),
        "{}",
        String::from_utf8_lossy(&answer)
    );
    assert!(answer.ends_with(b"ok"));
}

/// A buffered (chunked) body is kept, and sent again whole with its head.
#[tokio::test]
async fn a_buffered_body_handed_back_is_sent_again_whole() {
    let mut h = Harness::start(HttpConfig::default());
    h.client
        .write(b"POST /again HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n")
        .await;
    let (id, _) = h.scheduler.head().await;
    assert_eq!(h.scheduler.whole_body(id).await, b"hello");

    h.scheduler.send(id, &Frame::Retry { wait_ms: 5_000 }).await;
    let (again, _) = h.scheduler.head().await;
    assert_eq!(again, id);
    assert_eq!(h.scheduler.whole_body(id).await, b"hello");

    h.scheduler
        .respond(id, 200, &[("Content-Length", "0")], b"")
        .await;
    assert!(h.client.read_response().await.starts_with(b"HTTP/1.1 200 "));
}

/// A streamed body (a `Content-Length` the front end did not buffer) is not kept:
/// the bytes already went to the old scheduler, so the client gets `503` with the
/// `Retry-After` the wait implies, and nothing is sent again.
#[tokio::test]
async fn a_streamed_body_handed_back_is_answered_503_and_not_sent_again() {
    let mut h = Harness::start(HttpConfig::default());
    h.client
        .write(b"POST /big HTTP/1.1\r\nHost: a\r\nContent-Length: 10\r\n\r\n0123456789")
        .await;
    let (id, _) = h.scheduler.head().await;
    assert_eq!(h.scheduler.whole_body(id).await, b"0123456789");

    h.scheduler.send(id, &Frame::Retry { wait_ms: 5_000 }).await;
    let answer = h.client.read_to_end().await;
    assert!(
        answer.starts_with(b"HTTP/1.1 503 Service Unavailable\r\nRetry-After: 5\r\n"),
        "{}",
        String::from_utf8_lossy(&answer)
    );
    assert!(
        h.scheduler.next_within(QUIET).await.is_none(),
        "a streamed request is never sent again"
    );
}

/// A replacement that starts its answer inside the wait and streams past it is
/// answered once and whole: the wait bounds the re-send only, so no `503` is written
/// into the body and the client never sees a second head (#545).
#[tokio::test]
async fn a_replacement_that_streams_past_the_wait_is_answered_once_and_whole() {
    let mut h = Harness::start(HttpConfig::default());
    h.client
        .write(b"GET /stream HTTP/1.1\r\nHost: a\r\n\r\n")
        .await;
    let (id, _) = h.scheduler.head().await;
    h.scheduler.end().await;
    h.scheduler.send(id, &Frame::Retry { wait_ms: 100 }).await;
    let (again, _) = h.scheduler.head().await;
    assert_eq!(again, id);
    h.scheduler.end().await;

    let head = RespHead {
        status: 200,
        reason: Vec::new(),
        headers: vec![(b"Content-Length".to_vec(), b"17".to_vec())],
    };
    h.scheduler.send(id, &Frame::RespHead(head)).await;
    h.scheduler
        .send(id, &Frame::RespBody(b"first-half".to_vec()))
        .await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    h.scheduler
        .send(id, &Frame::RespBody(b"-second".to_vec()))
        .await;
    h.scheduler.send(id, &Frame::RespEnd).await;

    let answer = h.client.read_response().await;
    let text = String::from_utf8_lossy(&answer).into_owned();
    assert_eq!(text.matches("HTTP/1.1 ").count(), 1, "one head: {text}");
    assert!(!text.contains("503"), "no refusal in the body: {text}");
    assert!(answer.ends_with(b"first-half-second"), "{text}");
}

/// A replacement that answers only after the wait has run out still answers the
/// client `200`: the wait bounds the re-send, not the replacement's answer (#545).
#[tokio::test]
async fn a_replacement_that_answers_after_the_wait_is_still_answered_200() {
    let mut h = Harness::start(HttpConfig::default());
    h.client
        .write(b"GET /late HTTP/1.1\r\nHost: a\r\n\r\n")
        .await;
    let (id, _) = h.scheduler.head().await;
    h.scheduler.end().await;
    h.scheduler.send(id, &Frame::Retry { wait_ms: 100 }).await;
    let (again, _) = h.scheduler.head().await;
    assert_eq!(again, id);
    h.scheduler.end().await;

    tokio::time::sleep(Duration::from_millis(400)).await;
    h.scheduler
        .respond(id, 200, &[("Content-Length", "2")], b"ok")
        .await;
    let answer = h.client.read_response().await;
    assert!(
        answer.starts_with(b"HTTP/1.1 200 "),
        "{}",
        String::from_utf8_lossy(&answer)
    );
    assert!(answer.ends_with(b"ok"));
}

/// A request handed back with no wait left is answered `503` at once and not sent
/// again: the wait it had is over (#545).
#[tokio::test]
async fn a_request_handed_back_with_no_wait_left_is_answered_503_and_not_sent_again() {
    let mut h = Harness::start(HttpConfig::default());
    h.client
        .write(b"GET /spent HTTP/1.1\r\nHost: a\r\n\r\n")
        .await;
    let (id, _) = h.scheduler.head().await;
    h.scheduler.end().await;

    h.scheduler.send(id, &Frame::Retry { wait_ms: 0 }).await;
    let answer = h.client.read_to_end().await;
    assert!(
        answer.starts_with(b"HTTP/1.1 503 Service Unavailable\r\nRetry-After: 1\r\n"),
        "{}",
        String::from_utf8_lossy(&answer)
    );
    assert!(
        h.scheduler.next_within(QUIET).await.is_none(),
        "a request with no wait left is never sent again"
    );
}
