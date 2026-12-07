//! The websocket front end over real TCP (ADR-0018 point 8): the RFC 6455
//! handshake, the framing a client sees, and the `WS_*` frames the scheduler
//! sees on its `http.chan`.
//!
//! A real `serve_with` accept loop runs over a real listener, and a client on a
//! real TCP connection drives it. The scheduler end of `http.chan` is a scripted
//! peer on the other half of a `UnixStream::pair()`: it reads and writes the
//! real frame codec, and it grants credit the way the scheduler does.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use blastit_events::Event as ObsEvent;
use blastit_frame::WS_INBOUND_MESSAGES;
use blastit_frame::{Decoder, Frame, Limits, ReqHead, RespHead, WsMessage, WsOutput};
use blastit_http::{BufferBudget, Emit, HttpConfig, Server, TcpAcceptor, serve_with};
use blastit_ws::{
    Decoder as WsDecoder, Event as WsEvent, OP_BINARY, OP_CLOSE, OP_CONTINUATION, OP_PING, OP_PONG,
    OP_TEXT, Role, encode_frame,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UnixStream};
use tokio::time::{Instant, sleep, timeout};

/// How long a test waits for something that must arrive.
const PATIENCE: Duration = Duration::from_secs(5);
/// How long a test waits to decide something will not arrive.
const QUIET: Duration = Duration::from_millis(300);
/// The key and accept of RFC 6455 §1.3.
const KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";
const ACCEPT: &str = "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=";
/// A client mask (RFC 6455 §5.7's example). Masks need no randomness here.
const MASK: [u8; 4] = [0x37, 0xfa, 0x21, 0x3d];

//
// Harness: a scripted scheduler on one end of a socketpair, a real TCP client,
// and the real front end in between.
//

/// The scheduler end of `http.chan`.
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

    /// The next frame http sends, within `wait`. Window grants included.
    async fn raw_next(&mut self, wait: Duration) -> Option<(u32, Frame)> {
        loop {
            if let Some(frame) = self.decoder.next_frame().expect("frame on http.chan") {
                return Some(frame);
            }
            let read = timeout(wait, self.io.read(&mut self.buf))
                .await
                .ok()?
                .expect("read http.chan");
            assert_ne!(read, 0, "http.chan closed");
            self.decoder.push(&self.buf[..read]);
        }
    }

    /// The next frame that is not a window grant.
    async fn next(&mut self) -> (u32, Frame) {
        loop {
            match self.raw_next(PATIENCE).await {
                Some((_, Frame::Window { .. })) => continue,
                Some(frame) => return frame,
                None => panic!("http.chan went quiet"),
            }
        }
    }

    /// The next frame that is not a window grant, within `wait` rather than
    /// [`PATIENCE`]: a `1001` waits for the client's close frame first.
    async fn next_within(&mut self, wait: Duration) -> (u32, Frame) {
        loop {
            match self.raw_next(wait).await {
                Some((_, Frame::Window { .. })) => continue,
                Some(frame) => return frame,
                None => panic!("http.chan went quiet"),
            }
        }
    }

    /// Whether nothing but window grants arrives within [`QUIET`].
    async fn quiet(&mut self) -> bool {
        loop {
            match self.raw_next(QUIET).await {
                Some((_, Frame::Window { .. })) => continue,
                Some(_) => return false,
                None => return true,
            }
        }
    }

    /// The next window grant http sends, within [`PATIENCE`].
    async fn window(&mut self) -> u32 {
        match self.raw_next(PATIENCE).await {
            Some((_, Frame::Window { bytes })) => bytes,
            Some(other) => panic!("expected a window grant, got {other:?}"),
            None => panic!("no window grant arrived"),
        }
    }

    /// The next `WS_CONNECT`: its stream, head and offered subprotocols.
    async fn connect(&mut self) -> (u32, ReqHead, Vec<String>) {
        match self.next().await {
            (id, Frame::WsConnect { head, subprotocols }) => (id, head, subprotocols),
            other => panic!("expected WS_CONNECT, got {other:?}"),
        }
    }

    async fn send(&mut self, id: u32, frame: &Frame) {
        let mut wire = Vec::new();
        Limits::default()
            .encode(frame, id, &mut wire)
            .expect("encode");
        timeout(PATIENCE, self.io.write_all(&wire))
            .await
            .expect("http.chan went quiet")
            .expect("write http.chan");
    }
}

/// One real TCP client of the front end.
struct Client {
    io: TcpStream,
    /// Bytes read but not yet taken, in arrival order.
    raw: Vec<u8>,
    /// The server's frames, once the handshake is over.
    decoder: WsDecoder,
}

/// What [`Client::got`] found.
#[derive(Debug)]
enum Got {
    Event(WsEvent),
    Eof,
    Quiet,
}

impl Client {
    async fn connect(addr: SocketAddr) -> Self {
        let io = TcpStream::connect(addr).await.expect("connect");
        Self {
            io,
            raw: Vec::new(),
            decoder: WsDecoder::new(Role::Server, blastit_ws::Limits::default()),
        }
    }

    async fn write(&mut self, bytes: &[u8]) {
        timeout(PATIENCE, self.io.write_all(bytes))
            .await
            .expect("the front end stopped reading")
            .expect("write to the front end");
    }

    /// Read more bytes into `raw`: `Some(0)` at end of stream, `None` when
    /// nothing arrives within `wait`.
    async fn fill(&mut self, wait: Duration) -> Option<usize> {
        let mut buf = vec![0u8; 64 * 1024];
        match timeout(wait, self.io.read(&mut buf)).await {
            Err(_) => None,
            Ok(Ok(read)) => {
                self.raw.extend_from_slice(&buf[..read]);
                Some(read)
            }
            Ok(Err(_)) => Some(0),
        }
    }

    /// The response head, up to its blank line.
    async fn head(&mut self) -> String {
        loop {
            if let Some(end) = find(&self.raw, b"\r\n\r\n") {
                let head: Vec<u8> = self.raw.drain(..end + 4).collect();
                return String::from_utf8(head).expect("the head is text");
            }
            let read = self.fill(PATIENCE).await.expect("the front end went quiet");
            assert_ne!(read, 0, "closed before the head ended");
        }
    }

    /// Exactly `len` more bytes of the response.
    async fn exact(&mut self, len: usize) -> Vec<u8> {
        while self.raw.len() < len {
            let read = self.fill(PATIENCE).await.expect("the front end went quiet");
            assert_ne!(read, 0, "closed mid-body");
        }
        self.raw.drain(..len).collect()
    }

    /// The next server frame, or what arrived instead within `wait`.
    async fn got(&mut self, wait: Duration) -> Got {
        loop {
            if !self.raw.is_empty() {
                let bytes = std::mem::take(&mut self.raw);
                self.decoder.push(&bytes);
            }
            match self.decoder.next_event() {
                Ok(Some(event)) => return Got::Event(event),
                Ok(None) => {}
                Err(error) => panic!("a bad server frame: {error:?}"),
            }
            match self.fill(wait).await {
                None => return Got::Quiet,
                Some(0) => return Got::Eof,
                Some(_) => {}
            }
        }
    }

    /// The next server frame, which must arrive.
    async fn event(&mut self) -> WsEvent {
        match self.got(PATIENCE).await {
            Got::Event(event) => event,
            other => panic!("expected a server frame, got {other:?}"),
        }
    }

    /// The next server frames up to the end of the stream.
    async fn until_eof(&mut self) -> Vec<u8> {
        loop {
            match self.fill(PATIENCE).await {
                Some(0) => break,
                Some(_) => {}
                None => panic!("the front end did not close the connection"),
            }
        }
        std::mem::take(&mut self.raw)
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// A front end on a fresh listener, and the scheduler end of its channel.
async fn start(cfg: HttpConfig) -> (Scheduler, SocketAddr) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local address");
    let (http_chan, scheduler_chan) = UnixStream::pair().expect("socketpair");
    let emit: Emit = Arc::new(|_event: ObsEvent| {});
    tokio::spawn(serve_with(TcpAcceptor::new(listener), http_chan, cfg, emit));
    (Scheduler::new(scheduler_chan), addr)
}

/// A request line and host, then `headers`, then the blank line.
fn request(headers: &str) -> String {
    format!("GET /chat HTTP/1.1\r\nHost: example.test\r\n{headers}\r\n")
}

/// The headers of a valid upgrade request.
fn upgrade_headers() -> String {
    format!(
        "Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {KEY}\r\nSec-WebSocket-Version: 13\r\n"
    )
}

/// A masked client frame, as a browser writes it.
fn masked(opcode: u8, payload: &[u8]) -> Vec<u8> {
    encode_frame(opcode, payload, Some(MASK))
}

/// A masked client frame with `first` as its first byte, for the bits and the
/// fragments `encode_frame` never sets.
fn raw_masked(first: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![first, 0x80 | payload.len() as u8];
    out.extend_from_slice(&MASK);
    out.extend(
        payload
            .iter()
            .enumerate()
            .map(|(at, byte)| byte ^ MASK[at % 4]),
    );
    out
}

fn close_bytes(code: u16, reason: &str) -> Vec<u8> {
    let mut payload = code.to_be_bytes().to_vec();
    payload.extend_from_slice(reason.as_bytes());
    masked(OP_CLOSE, &payload)
}

/// The next close frame's code, skipping the server's pings and pongs.
async fn next_close(client: &mut Client) -> u16 {
    loop {
        match client.got(PATIENCE).await {
            Got::Event(WsEvent::Close { code, .. }) => return code.expect("a close with a code"),
            Got::Event(_) => continue,
            other => panic!("expected a close frame, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn a_matching_pong_is_relayed_to_the_view_as_ws_pong() {
    let (mut sched, addr) = start(HttpConfig::default()).await;
    let (mut client, id, _) = accepted(addr, &mut sched, "", "").await;
    sched
        .send(id, &Frame::WsSend(WsOutput::Ping(b"beat".to_vec())))
        .await;
    assert_eq!(client.event().await, WsEvent::Ping(b"beat".to_vec()));
    client.write(&masked(OP_PONG, b"beat")).await;
    assert_eq!(sched.next().await, (id, Frame::WsPong(b"beat".to_vec())));
}

#[tokio::test]
async fn an_unsolicited_or_early_pong_never_reaches_the_view() {
    let (mut sched, addr) = start(HttpConfig::default()).await;
    let (mut client, id, _) = accepted(addr, &mut sched, "", "").await;
    // A pong before any ping was written answers nothing.
    client.write(&masked(OP_PONG, b"early")).await;
    assert!(sched.quiet().await, "an unsolicited pong reached the view");

    sched
        .send(id, &Frame::WsSend(WsOutput::Ping(b"early".to_vec())))
        .await;
    assert_eq!(client.event().await, WsEvent::Ping(b"early".to_vec()));
    client.write(&masked(OP_PONG, b"early")).await;
    assert_eq!(sched.next().await, (id, Frame::WsPong(b"early".to_vec())));
    // The one pong the ping earned is spent: a repeat is dropped.
    client.write(&masked(OP_PONG, b"early")).await;
    assert!(
        sched.quiet().await,
        "a second pong for one ping reached the view"
    );
}

#[tokio::test]
async fn a_mismatched_pong_is_dropped_and_the_ping_stays_outstanding() {
    let (mut sched, addr) = start(HttpConfig::default()).await;
    let (mut client, id, _) = accepted(addr, &mut sched, "", "").await;
    sched
        .send(id, &Frame::WsSend(WsOutput::Ping(b"a".to_vec())))
        .await;
    assert_eq!(client.event().await, WsEvent::Ping(b"a".to_vec()));
    client.write(&masked(OP_PONG, b"b")).await;
    assert!(sched.quiet().await, "a mismatched pong reached the view");
    client.write(&masked(OP_PONG, b"a")).await;
    assert_eq!(sched.next().await, (id, Frame::WsPong(b"a".to_vec())));
}

#[tokio::test]
async fn a_newer_ping_replaces_the_outstanding_one() {
    let (mut sched, addr) = start(HttpConfig::default()).await;
    let (mut client, id, _) = accepted(addr, &mut sched, "", "").await;
    sched
        .send(id, &Frame::WsSend(WsOutput::Ping(b"one".to_vec())))
        .await;
    sched
        .send(id, &Frame::WsSend(WsOutput::Ping(b"two".to_vec())))
        .await;
    assert_eq!(client.event().await, WsEvent::Ping(b"one".to_vec()));
    assert_eq!(client.event().await, WsEvent::Ping(b"two".to_vec()));
    // The older ping was replaced: its pong answers nothing.
    client.write(&masked(OP_PONG, b"one")).await;
    assert!(
        sched.quiet().await,
        "the replaced ping's pong reached the view"
    );
    client.write(&masked(OP_PONG, b"two")).await;
    assert_eq!(sched.next().await, (id, Frame::WsPong(b"two".to_vec())));
}

#[tokio::test]
async fn a_pong_over_125_bytes_closes_1002() {
    let (mut sched, addr) = start(HttpConfig::default()).await;
    let (mut client, id, _) = accepted(addr, &mut sched, "", "").await;
    client.write(&masked(OP_PONG, &[7; 126])).await;
    assert_close(client.event().await, 1002);
    assert_eq!(sched.next().await, (id, Frame::WsDisconnect { code: 1002 }));
}

#[tokio::test]
async fn a_client_that_answers_its_pings_stays_open_past_the_idle_bound() {
    let cfg = HttpConfig {
        keepalive_timeout: Duration::from_millis(300),
        ..HttpConfig::default()
    };
    let (mut sched, addr) = start(cfg).await;
    let (mut client, id, _) = accepted(addr, &mut sched, "", "").await;
    // Ten round trips, 120 ms apart: 1.2 s, four times the idle bound. Each relayed
    // pong is client data, so the idle clock never runs out.
    for round in 0..10u8 {
        let payload = vec![round];
        sched
            .send(id, &Frame::WsSend(WsOutput::Ping(payload.clone())))
            .await;
        assert_eq!(client.event().await, WsEvent::Ping(payload.clone()));
        client.write(&masked(OP_PONG, &payload)).await;
        assert_eq!(sched.next().await, (id, Frame::WsPong(payload)));
        sleep(Duration::from_millis(120)).await;
    }
    sched
        .send(
            id,
            &Frame::WsSend(WsOutput::Message(WsMessage::Text("alive".to_string()))),
        )
        .await;
    assert_eq!(client.event().await, WsEvent::Text("alive".to_string()));
}

#[tokio::test]
async fn pings_to_a_client_that_never_answers_do_not_keep_it_open() {
    let cfg = HttpConfig {
        keepalive_timeout: Duration::from_millis(300),
        ..HttpConfig::default()
    };
    let (mut sched, addr) = start(cfg).await;
    let (mut client, id, _) = accepted(addr, &mut sched, "", "").await;
    // Pings every 50 ms for a second, and the client never answers or reads them.
    for round in 0..20u8 {
        sched
            .send(id, &Frame::WsSend(WsOutput::Ping(vec![round])))
            .await;
        sleep(Duration::from_millis(50)).await;
    }
    // Only the idle clock closes it: 1001, going away.
    assert_eq!(next_close(&mut client).await, 1001);
    let closed_at = Instant::now();
    // The client never answers the close, so `http` shuts the connection once its
    // 5 s wait is over, and only then reports `WS_DISCONNECT`.
    assert_eq!(
        sched.next_within(Duration::from_secs(10)).await,
        (id, Frame::WsDisconnect { code: 1001 })
    );
    let waited = closed_at.elapsed();
    assert!(
        waited >= Duration::from_secs(4) && waited < Duration::from_secs(9),
        "the close waited {waited:?}"
    );
}

/// Upgrade on a fresh connection and let the view accept with `subprotocol`.
/// Returns the client, the stream, and the `101`'s head.
async fn accepted(
    addr: SocketAddr,
    sched: &mut Scheduler,
    extra: &str,
    subprotocol: &str,
) -> (Client, u32, String) {
    let mut client = Client::connect(addr).await;
    let headers = format!("{}{extra}", upgrade_headers());
    client.write(request(&headers).as_bytes()).await;
    let (id, _, _) = sched.connect().await;
    sched
        .send(
            id,
            &Frame::WsAccept {
                subprotocol: subprotocol.to_string(),
                headers: Vec::new(),
            },
        )
        .await;
    let head = client.head().await;
    assert!(head.starts_with("HTTP/1.1 101 "), "{head}");
    // The `101` is on the wire, so http says the socket is open.
    assert_eq!(sched.next().await, (id, Frame::WsOpened));
    (client, id, head)
}

/// Upgrade with `headers`, which the front end must refuse before any
/// `WS_CONNECT`: the answer's status line is returned.
async fn refused_upgrade(headers: &str) -> String {
    let (mut sched, addr) = start(HttpConfig::default()).await;
    let mut client = Client::connect(addr).await;
    client.write(request(headers).as_bytes()).await;
    let answer = String::from_utf8_lossy(&client.until_eof().await).into_owned();
    assert!(
        sched.quiet().await,
        "a refused upgrade reached the scheduler"
    );
    answer
}

//
// The handshake (RFC 6455 §4.2).
//

#[tokio::test]
async fn the_handshake_answers_the_rfc_sample_key_and_names_the_protocol() {
    let (mut sched, addr) = start(HttpConfig::default()).await;
    let (_client, _, head) = accepted(addr, &mut sched, "", "").await;
    assert!(
        head.contains(&format!("Sec-WebSocket-Accept: {ACCEPT}\r\n")),
        "{head}"
    );
    assert!(head.contains("Upgrade: websocket\r\n"), "{head}");
    assert!(head.contains("Connection: Upgrade\r\n"), "{head}");
}

#[tokio::test]
async fn a_wrong_version_is_426_naming_13_and_never_reaches_the_view() {
    let headers =
        upgrade_headers().replace("Sec-WebSocket-Version: 13", "Sec-WebSocket-Version: 8");
    let answer = refused_upgrade(&headers).await;
    assert!(answer.starts_with("HTTP/1.1 426 "), "{answer}");
    assert!(answer.contains("Sec-WebSocket-Version: 13\r\n"), "{answer}");
}

#[tokio::test]
async fn a_key_that_is_not_sixteen_bytes_is_400() {
    let headers = upgrade_headers().replace(KEY, "abc");
    let answer = refused_upgrade(&headers).await;
    assert!(answer.starts_with("HTTP/1.1 400 "), "{answer}");
}

#[tokio::test]
async fn a_body_on_an_upgrade_is_400() {
    let answer = refused_upgrade(&format!("{}Content-Length: 1\r\n", upgrade_headers())).await;
    assert!(answer.starts_with("HTTP/1.1 400 "), "{answer}");
}

#[tokio::test]
async fn an_h2c_upgrade_is_still_501() {
    let answer = refused_upgrade("Upgrade: h2c\r\nConnection: Upgrade\r\n").await;
    assert!(answer.starts_with("HTTP/1.1 501 "), "{answer}");
}

#[tokio::test]
async fn a_subprotocol_with_a_non_token_byte_is_400_before_ws_connect() {
    for offered in ["bad@name", "bad\u{1}name"] {
        let headers = format!("{}Sec-WebSocket-Protocol: {offered}\r\n", upgrade_headers());
        let answer = refused_upgrade(&headers).await;
        assert!(answer.starts_with("HTTP/1.1 400 "), "{offered:?}: {answer}");
    }
}

#[tokio::test]
async fn the_chosen_subprotocol_is_written_and_the_offer_is_forwarded() {
    let (mut sched, addr) = start(HttpConfig::default()).await;
    let mut client = Client::connect(addr).await;
    let headers = format!(
        "{}Sec-WebSocket-Protocol: chat, superchat\r\n",
        upgrade_headers()
    );
    client.write(request(&headers).as_bytes()).await;
    let (id, _, offered) = sched.connect().await;
    assert_eq!(offered, ["chat", "superchat"]);
    sched
        .send(
            id,
            &Frame::WsAccept {
                subprotocol: "chat".to_string(),
                headers: Vec::new(),
            },
        )
        .await;
    let head = client.head().await;
    assert!(head.contains("Sec-WebSocket-Protocol: chat\r\n"), "{head}");
}

#[tokio::test]
async fn extensions_are_never_forwarded_nor_negotiated() {
    let (mut sched, addr) = start(HttpConfig::default()).await;
    let mut client = Client::connect(addr).await;
    let headers = format!(
        "{}Sec-WebSocket-Extensions: permessage-deflate\r\n",
        upgrade_headers()
    );
    client.write(request(&headers).as_bytes()).await;
    let (id, head, _) = sched.connect().await;
    assert!(
        !head
            .headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case(b"sec-websocket-extensions")),
        "the view was offered the extension"
    );
    sched
        .send(
            id,
            &Frame::WsAccept {
                subprotocol: String::new(),
                headers: Vec::new(),
            },
        )
        .await;
    let answer = client.head().await;
    assert!(!answer.contains("Sec-WebSocket-Extensions"), "{answer}");
}

#[tokio::test]
async fn a_refusal_before_accept_is_relayed_as_an_ordinary_response() {
    let (mut sched, addr) = start(HttpConfig::default()).await;
    let mut client = Client::connect(addr).await;
    client.write(request(&upgrade_headers()).as_bytes()).await;
    let (id, _, _) = sched.connect().await;
    let refusal = RespHead {
        status: 403,
        reason: Vec::new(),
        headers: vec![(b"Content-Length".to_vec(), b"2".to_vec())],
    };
    sched.send(id, &Frame::RespHead(refusal)).await;
    sched.send(id, &Frame::RespBody(b"no".to_vec())).await;
    sched.send(id, &Frame::RespEnd).await;
    let head = client.head().await;
    assert!(head.starts_with("HTTP/1.1 403 "), "{head}");
    assert_eq!(client.exact(2).await, b"no");
}

#[tokio::test]
async fn a_close_before_accept_is_answered_403() {
    let (mut sched, addr) = start(HttpConfig::default()).await;
    let mut client = Client::connect(addr).await;
    client.write(request(&upgrade_headers()).as_bytes()).await;
    let (id, _, _) = sched.connect().await;
    let close = Frame::WsSend(WsOutput::Close {
        code: 1008,
        reason: "no".to_string(),
    });
    sched.send(id, &close).await;
    let answer = String::from_utf8_lossy(&client.until_eof().await).into_owned();
    assert!(answer.starts_with("HTTP/1.1 403 "), "{answer}");
}

//
// The framing a client sees, and the `WS_*` frames the scheduler sees.
//

#[tokio::test]
async fn text_and_binary_messages_echo_both_ways() {
    let (mut sched, addr) = start(HttpConfig::default()).await;
    let (mut client, id, _) = accepted(addr, &mut sched, "", "").await;
    client.write(&masked(OP_TEXT, b"hi")).await;
    client.write(&masked(OP_BINARY, &[1, 2, 3])).await;
    assert_eq!(
        sched.next().await,
        (id, Frame::WsRecv(WsMessage::Text("hi".to_string())))
    );
    assert_eq!(
        sched.next().await,
        (id, Frame::WsRecv(WsMessage::Bytes(vec![1, 2, 3])))
    );
    let out = |message| Frame::WsSend(WsOutput::Message(message));
    sched
        .send(id, &out(WsMessage::Text("yo".to_string())))
        .await;
    sched.send(id, &out(WsMessage::Bytes(vec![9]))).await;
    assert_eq!(client.event().await, WsEvent::Text("yo".to_string()));
    assert_eq!(client.event().await, WsEvent::Binary(vec![9]));
}

#[tokio::test]
async fn an_unmasked_client_frame_is_closed_1002_then_disconnected() {
    let (mut sched, addr) = start(HttpConfig::default()).await;
    let (mut client, id, _) = accepted(addr, &mut sched, "", "").await;
    client.write(&encode_frame(OP_TEXT, b"x", None)).await;
    assert_close(client.event().await, 1002);
    assert_eq!(sched.next().await, (id, Frame::WsDisconnect { code: 1002 }));
}

#[tokio::test]
async fn a_reserved_bit_is_closed_1002() {
    let (mut sched, addr) = start(HttpConfig::default()).await;
    let (mut client, id, _) = accepted(addr, &mut sched, "", "").await;
    client.write(&raw_masked(0xC1, b"x")).await;
    assert_close(client.event().await, 1002);
    assert_eq!(sched.next().await, (id, Frame::WsDisconnect { code: 1002 }));
}

#[tokio::test]
async fn an_oversized_message_is_closed_1009_and_nothing_reaches_the_view() {
    let cfg = HttpConfig {
        frame_limits: Limits::new(1024).expect("limits"),
        ..HttpConfig::default()
    };
    let (mut sched, addr) = start(cfg).await;
    let (mut client, id, _) = accepted(addr, &mut sched, "", "").await;
    client.write(&masked(OP_BINARY, &vec![0u8; 2000])).await;
    assert_close_with(client.event().await, 1009, "message is too large");
    assert_eq!(sched.next().await, (id, Frame::WsDisconnect { code: 1009 }));
}

#[tokio::test]
async fn text_that_is_not_utf8_is_closed_1007() {
    let (mut sched, addr) = start(HttpConfig::default()).await;
    let (mut client, id, _) = accepted(addr, &mut sched, "", "").await;
    client.write(&masked(OP_TEXT, &[0xff])).await;
    assert_close(client.event().await, 1007);
    assert_eq!(sched.next().await, (id, Frame::WsDisconnect { code: 1007 }));
}

#[tokio::test]
async fn a_fragmented_message_reaches_the_view_as_one_ws_recv() {
    let (mut sched, addr) = start(HttpConfig::default()).await;
    let (mut client, id, _) = accepted(addr, &mut sched, "", "").await;
    // A text message in two fragments: FIN clear, then a continuation with FIN.
    client.write(&raw_masked(0x01, b"hel")).await;
    client.write(&raw_masked(0x80, b"lo")).await;
    assert_eq!(
        sched.next().await,
        (id, Frame::WsRecv(WsMessage::Text("hello".to_string())))
    );
    assert!(
        sched.quiet().await,
        "a fragment reached the view on its own"
    );
}

#[tokio::test]
async fn a_ping_is_answered_with_a_pong_and_never_reaches_the_view() {
    let (mut sched, addr) = start(HttpConfig::default()).await;
    let (mut client, _, _) = accepted(addr, &mut sched, "", "").await;
    client.write(&masked(OP_PING, b"p")).await;
    assert_eq!(client.event().await, WsEvent::Pong(b"p".to_vec()));
    assert!(sched.quiet().await, "a ping reached the view");
}

#[tokio::test]
async fn a_ping_flood_is_answered_only_within_its_bound() {
    let (mut sched, addr) = start(HttpConfig::default()).await;
    let (mut client, _, _) = accepted(addr, &mut sched, "", "").await;
    let flood: Vec<u8> = (0..200).flat_map(|_| masked(OP_PING, b"p")).collect();
    client.write(&flood).await;
    let mut pongs = 0;
    while let Got::Event(WsEvent::Pong(_)) = client.got(QUIET).await {
        pongs += 1;
    }
    assert!((1..=20).contains(&pongs), "{pongs} pongs for 200 pings");
    assert!(sched.quiet().await, "a ping reached the view");
}

#[tokio::test]
async fn a_client_close_is_echoed_and_the_view_learns_its_code() {
    let (mut sched, addr) = start(HttpConfig::default()).await;
    let (mut client, id, _) = accepted(addr, &mut sched, "", "").await;
    client.write(&close_bytes(1000, "bye")).await;
    assert_close(client.event().await, 1000);
    assert_eq!(sched.next().await, (id, Frame::WsDisconnect { code: 1000 }));
    assert!(client.until_eof().await.is_empty());
}

#[tokio::test]
async fn a_dropped_tcp_connection_disconnects_the_view_1001_never_1006() {
    let (mut sched, addr) = start(HttpConfig::default()).await;
    let (client, id, _) = accepted(addr, &mut sched, "", "").await;
    drop(client);
    assert_eq!(sched.next().await, (id, Frame::WsDisconnect { code: 1001 }));
}

#[tokio::test]
async fn a_view_close_is_written_and_disconnects_once_the_client_answers() {
    let (mut sched, addr) = start(HttpConfig::default()).await;
    let (mut client, id, _) = accepted(addr, &mut sched, "", "").await;
    let close = Frame::WsSend(WsOutput::Close {
        code: 1000,
        reason: "bye".to_string(),
    });
    sched.send(id, &close).await;
    match client.event().await {
        WsEvent::Close { code, reason } => {
            assert_eq!(code, Some(1000));
            assert_eq!(reason, "bye");
        }
        other => panic!("expected the view's close, got {other:?}"),
    }
    client.write(&close_bytes(1000, "")).await;
    assert_eq!(sched.next().await, (id, Frame::WsDisconnect { code: 1000 }));
    assert!(client.until_eof().await.is_empty());
}

#[tokio::test]
async fn a_scheduler_cancel_closes_1013_and_then_the_tcp_connection() {
    let (mut sched, addr) = start(HttpConfig::default()).await;
    let (mut client, id, _) = accepted(addr, &mut sched, "", "").await;
    let cancel = Frame::WsSend(WsOutput::Close {
        code: 1013,
        reason: "blastit: view busy, try again".to_string(),
    });
    sched.send(id, &cancel).await;
    assert_close(client.event().await, 1013);
    // The client never answers, so the socket ends after its close-wait.
    assert!(client.until_eof().await.is_empty());
}

#[tokio::test]
async fn the_view_only_sees_the_credit_it_was_granted() {
    let (mut sched, addr) = start(HttpConfig::default()).await;
    let (mut client, id, _) = accepted(addr, &mut sched, "", "").await;
    let big = vec![5u8; 600_000];
    client.write(&masked(OP_BINARY, &big)).await;
    assert_eq!(
        sched.next().await,
        (id, Frame::WsRecv(WsMessage::Bytes(big.clone())))
    );
    // The second message is 600 000 bytes against 448 576 bytes of credit left:
    // it waits at the socket, and the view sees nothing more.
    client.write(&masked(OP_BINARY, &big)).await;
    assert!(sched.quiet().await, "a message went past the view's credit");
    sched.send(id, &Frame::Window { bytes: 600_000 }).await;
    assert_eq!(
        sched.next().await,
        (id, Frame::WsRecv(WsMessage::Bytes(big)))
    );
}

#[tokio::test]
async fn the_window_is_granted_only_as_the_client_receives_bytes() {
    let (mut sched, addr) = start(HttpConfig::default()).await;
    let (mut client, id, _) = accepted(addr, &mut sched, "", "").await;
    let chunk = vec![7u8; 256 * 1024];
    let out = |data: &[u8]| Frame::WsSend(WsOutput::Message(WsMessage::Bytes(data.to_vec())));
    sched.send(id, &out(&chunk)).await;
    assert!(
        sched.raw_next(QUIET).await.is_none(),
        "a grant came back before the view had spent most of its window"
    );
    assert!(matches!(client.event().await, WsEvent::Binary(_)));
    for _ in 0..3 {
        sched.send(id, &out(&chunk)).await;
    }
    for _ in 0..3 {
        assert!(matches!(client.event().await, WsEvent::Binary(_)));
    }
    assert_eq!(sched.window().await, 1024 * 1024);
}

#[tokio::test]
async fn an_idle_socket_is_closed_1001_after_the_keepalive_timeout() {
    let cfg = HttpConfig {
        keepalive_timeout: Duration::from_millis(300),
        ..HttpConfig::default()
    };
    let (mut sched, addr) = start(cfg).await;
    let (mut client, id, _) = accepted(addr, &mut sched, "", "").await;
    assert_close_with(client.event().await, 1001, "idle timeout");
    // This client never answers the close, so `http` waits the 5 s the close
    // allows, then shuts the connection and only then reports `WS_DISCONNECT`.
    assert_eq!(
        sched.next_within(Duration::from_secs(10)).await,
        (id, Frame::WsDisconnect { code: 1001 })
    );
}

#[tokio::test]
async fn a_normal_request_still_works_on_the_same_server_after_a_websocket() {
    let (mut sched, addr) = start(HttpConfig::default()).await;
    let (client, id, _) = accepted(addr, &mut sched, "", "").await;
    drop(client);
    assert_eq!(sched.next().await, (id, Frame::WsDisconnect { code: 1001 }));

    let mut plain = Client::connect(addr).await;
    plain
        .write(b"GET /plain HTTP/1.1\r\nHost: example.test\r\n\r\n")
        .await;
    let (plain_id, head) = match sched.next().await {
        (id, Frame::ReqHead(head)) => (id, head),
        other => panic!("expected REQ_HEAD, got {other:?}"),
    };
    assert_eq!(head.target, b"/plain");
    let answer = RespHead {
        status: 200,
        reason: Vec::new(),
        headers: vec![(b"Content-Length".to_vec(), b"2".to_vec())],
    };
    sched.send(plain_id, &Frame::RespHead(answer)).await;
    sched.send(plain_id, &Frame::RespBody(b"ok".to_vec())).await;
    sched.send(plain_id, &Frame::RespEnd).await;
    assert!(plain.head().await.starts_with("HTTP/1.1 200 "));
    assert_eq!(plain.exact(2).await, b"ok");
}

#[tokio::test]
async fn a_stream_the_front_end_fails_still_reports_its_socket_closed_1011() {
    // A stream may hold no more than 1 KiB, so a 2 KiB message fails it. Nothing
    // else will end the socket for the scheduler, which may be waiting for its
    // `WS_DISCONNECT` (a drain does), so the report goes out anyway.
    let cfg = HttpConfig {
        stream_buffer_bytes: 1024,
        ..HttpConfig::default()
    };
    let (mut sched, addr) = start(cfg).await;
    let (_client, id, _) = accepted(addr, &mut sched, "", "").await;
    let message = Frame::WsSend(WsOutput::Message(WsMessage::Bytes(vec![7u8; 2048])));
    sched.send(id, &message).await;
    // The failed stream is cancelled first; then the socket reports `1011`.
    let mut next = sched.next().await;
    if next == (id, Frame::Cancel) {
        next = sched.next().await;
    }
    assert_eq!(next, (id, Frame::WsDisconnect { code: 1011 }));
}

/// Assert `event` is a close with `code`.
fn assert_close(event: WsEvent, code: u16) {
    match event {
        WsEvent::Close { code: got, .. } => assert_eq!(got, Some(code), "close code"),
        other => panic!("expected a close {code}, got {other:?}"),
    }
}

/// Assert `event` is a close with `code` and `reason`.
fn assert_close_with(event: WsEvent, code: u16, reason: &str) {
    match event {
        WsEvent::Close {
            code: got,
            reason: text,
        } => {
            assert_eq!(got, Some(code), "close code");
            assert_eq!(text, reason, "close reason");
        }
        other => panic!("expected a close {code}, got {other:?}"),
    }
}

/// A front end whose shared buffer budget holds `capacity` bytes.
async fn start_with_budget(cfg: HttpConfig, capacity: usize) -> (Scheduler, SocketAddr) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local address");
    let (http_chan, scheduler_chan) = UnixStream::pair().expect("socketpair");
    let emit: Emit = Arc::new(|_event: ObsEvent| {});
    let server = Arc::new(Server::with_budget(
        http_chan,
        cfg,
        emit,
        BufferBudget::new(capacity),
    ));
    tokio::spawn(async move { server.run(TcpAcceptor::new(listener)).await });
    (Scheduler::new(scheduler_chan), addr)
}

#[tokio::test]
async fn a_flooded_socket_is_throttled_at_its_window_and_not_killed() {
    let (mut sched, addr) = start(HttpConfig::default()).await;
    let (mut client, id, _) = accepted(addr, &mut sched, "", "").await;
    // A thousand empty messages against a view that admits nothing.
    let flood: Vec<u8> = (0..1000).flat_map(|_| masked(OP_TEXT, b"")).collect();
    client.write(&flood).await;
    let mut admitted = 0;
    while let Some((_, frame)) = sched.raw_next(QUIET).await {
        if matches!(frame, Frame::WsRecv(_)) {
            admitted += 1;
        }
    }
    assert_eq!(admitted, WS_INBOUND_MESSAGES, "messages past the window");
    // One admission frees one message, and the socket carries on.
    sched.send(id, &Frame::Window { bytes: 1 }).await;
    assert_eq!(
        sched.next().await,
        (id, Frame::WsRecv(WsMessage::Text(String::new())))
    );
    assert!(sched.quiet().await, "a second message went past the window");
}

#[tokio::test]
async fn bytes_after_the_upgrade_head_are_refused_400_before_ws_connect() {
    let (mut sched, addr) = start(HttpConfig::default()).await;
    let mut client = Client::connect(addr).await;
    client
        .write(format!("{}GARBAGE", request(&upgrade_headers())).as_bytes())
        .await;
    let answer = String::from_utf8_lossy(&client.until_eof().await).into_owned();
    assert!(answer.starts_with("HTTP/1.1 400 "), "{answer}");
    assert!(
        sched.quiet().await,
        "a refused upgrade reached the scheduler"
    );
}

#[tokio::test]
async fn bytes_sent_before_the_101_are_refused_400() {
    let (mut sched, addr) = start(HttpConfig::default()).await;
    let mut client = Client::connect(addr).await;
    client.write(request(&upgrade_headers()).as_bytes()).await;
    let _ = sched.connect().await;
    client.write(b"early").await;
    let answer = String::from_utf8_lossy(&client.until_eof().await).into_owned();
    assert!(answer.starts_with("HTTP/1.1 400 "), "{answer}");
}

#[tokio::test]
async fn a_duplicate_upgrade_header_is_400_not_501() {
    let answer = refused_upgrade(&format!("{}Upgrade: websocket\r\n", upgrade_headers())).await;
    assert!(answer.starts_with("HTTP/1.1 400 "), "{answer}");
}

#[tokio::test]
async fn an_invalid_subprotocol_accept_fails_the_socket_1011_not_a_cancel() {
    let (mut sched, addr) = start(HttpConfig::default()).await;
    let mut client = Client::connect(addr).await;
    client.write(request(&upgrade_headers()).as_bytes()).await;
    let (id, _, _) = sched.connect().await;
    // A subprotocol the client never offered: the scheduler has accepted, so
    // http owes it a disconnect, and the client a 502.
    sched
        .send(
            id,
            &Frame::WsAccept {
                subprotocol: "evil".to_string(),
                headers: Vec::new(),
            },
        )
        .await;
    assert_eq!(sched.next().await, (id, Frame::WsDisconnect { code: 1011 }));
    let answer = String::from_utf8_lossy(&client.until_eof().await).into_owned();
    assert!(answer.starts_with("HTTP/1.1 502 "), "{answer}");
}

#[tokio::test]
async fn a_socket_that_overruns_the_shared_budget_is_closed_1013() {
    let (mut sched, addr) = start_with_budget(HttpConfig::default(), 1000).await;
    let (mut client, id, _) = accepted(addr, &mut sched, "", "").await;
    // The first fragment fits the budget; the second would take the socket past it.
    let mut first = masked(OP_BINARY, &[0u8; 600]);
    first[0] &= 0x7f;
    client.write(&first).await;
    client.write(&masked(OP_CONTINUATION, &[0u8; 600])).await;
    assert_close_with(
        client.event().await,
        1013,
        "blastit: buffer full, try again",
    );
    assert_eq!(sched.next().await, (id, Frame::WsDisconnect { code: 1013 }));
}

#[tokio::test]
async fn a_message_over_one_window_is_1009_even_when_the_frame_limit_is_larger() {
    let cfg = HttpConfig {
        frame_limits: Limits::new(2 * 1024 * 1024).expect("limits"),
        ..HttpConfig::default()
    };
    let (mut sched, addr) = start(cfg).await;
    let (mut client, id, _) = accepted(addr, &mut sched, "", "").await;
    // The header alone declares 1.5 MiB: refused before any payload arrives.
    let mut header = vec![0x82, 0xFF];
    header.extend_from_slice(&(3u64 * 512 * 1024).to_be_bytes());
    header.extend_from_slice(&MASK);
    client.write(&header).await;
    assert_close_with(client.event().await, 1009, "message is too large");
    assert_eq!(sched.next().await, (id, Frame::WsDisconnect { code: 1009 }));
}

#[tokio::test]
async fn a_view_close_to_a_client_that_stopped_reading_ends_within_the_close_wait() {
    // A duplex pipe of 128 bytes that the client never drains after its `101`:
    // the close frame cannot be written, and must give up within the close wait,
    // not the keepalive, which is 30 s here.
    let (http_chan, scheduler_chan) = UnixStream::pair().expect("socketpair");
    let mut sched = Scheduler::new(scheduler_chan);
    let (server_side, mut client) = tokio::io::duplex(128);
    let emit: Emit = Arc::new(|_event: ObsEvent| {});
    let cfg = HttpConfig {
        keepalive_timeout: Duration::from_secs(30),
        ..HttpConfig::default()
    };
    let server = Arc::new(Server::new(http_chan, cfg, emit));
    tokio::spawn(async move {
        let _ = server.serve_connection(server_side, "127.0.0.1:1").await;
    });
    client
        .write_all(request(&upgrade_headers()).as_bytes())
        .await
        .expect("write the upgrade");
    let (id, _, _) = sched.connect().await;
    sched
        .send(
            id,
            &Frame::WsAccept {
                subprotocol: String::new(),
                headers: Vec::new(),
            },
        )
        .await;
    let mut head = Vec::new();
    while find(&head, b"\r\n\r\n").is_none() {
        let mut buf = [0u8; 64];
        let read = client.read(&mut buf).await.expect("read the 101");
        assert_ne!(read, 0, "closed before the 101");
        head.extend_from_slice(&buf[..read]);
    }
    // The `101` was written, so http says the socket is open before anything else.
    assert_eq!(sched.next().await, (id, Frame::WsOpened));
    // A 125-byte frame fills the pipe; the close frame then has three bytes free.
    let payload = vec![7u8; 123];
    sched
        .send(
            id,
            &Frame::WsSend(WsOutput::Message(WsMessage::Bytes(payload))),
        )
        .await;
    sched
        .send(
            id,
            &Frame::WsSend(WsOutput::Close {
                code: 1000,
                reason: String::new(),
            }),
        )
        .await;
    // The close could not be written within the close wait, so the client is
    // taken for gone: `1001`. `sched.next` waits 5 s, far short of the 30 s keepalive.
    assert_eq!(sched.next().await, (id, Frame::WsDisconnect { code: 1001 }));
}

/// A `101` the client never reads cannot be written: the pipe holds less than the
/// head, so the first write blocks until the keepalive bound gives up. The socket is
/// then failed `1011`, because the `101` never reached the client (ADR-0018 point 8).
/// The going-away `1001` a failed write used to send is the regression this pins.
#[tokio::test]
async fn a_101_the_client_never_reads_fails_the_socket_1011_not_1001() {
    let (http_chan, scheduler_chan) = UnixStream::pair().expect("socketpair");
    let mut sched = Scheduler::new(scheduler_chan);
    // Smaller than the `101` head, and never read. The client stays alive, so the
    // write blocks rather than failing with a broken pipe.
    let (server_side, mut client) = tokio::io::duplex(64);
    let emit: Emit = Arc::new(|_event: ObsEvent| {});
    let cfg = HttpConfig {
        keepalive_timeout: Duration::from_millis(300),
        ..HttpConfig::default()
    };
    let server = Arc::new(Server::new(http_chan, cfg, emit));
    tokio::spawn(async move {
        let _ = server.serve_connection(server_side, "127.0.0.1:1").await;
    });
    client
        .write_all(request(&upgrade_headers()).as_bytes())
        .await
        .expect("write the upgrade");
    let (id, _, _) = sched.connect().await;
    sched
        .send(
            id,
            &Frame::WsAccept {
                subprotocol: String::new(),
                headers: Vec::new(),
            },
        )
        .await;
    assert_eq!(
        sched.next().await,
        (id, Frame::WsDisconnect { code: 1011 }),
        "a 101 the client never reads fails the socket 1011; 1001 is the regression \
         (the going-away close a failed write used to send)"
    );
}
