//! A minimal RFC 6455 client over a plain `TcpStream`, for the websocket legs.
//!
//! Standard library only, so a leg speaks the wire the way a browser does: it
//! masks every frame it sends, refuses a server frame that is masked, and checks
//! the `101` against RFC 6455 §1.3's worked example. A leg that needs a frame no
//! client may send (unmasked, reserved, oversized) builds it with [`frame`] and
//! writes it with [`Socket::send_raw`]; nothing here refuses a frame for the test.

use std::fmt;
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

/// The `Sec-WebSocket-Key` of RFC 6455's worked example (§1.3).
pub const KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";
/// The `Sec-WebSocket-Accept` the server answers [`KEY`] with (RFC 6455 §1.3).
pub const ACCEPT: &str = "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=";
/// The mask every client frame here carries.
pub const MASK: [u8; 4] = [0x37, 0xfa, 0x21, 0x3d];

pub const OP_TEXT: u8 = 0x1;
pub const OP_BINARY: u8 = 0x2;
pub const OP_CLOSE: u8 = 0x8;
const OP_PING: u8 = 0x9;
const OP_PONG: u8 = 0xa;

/// How long one read waits before it is a timeout. A loaded host can hold a
/// view's answer for many seconds, so this bound is generous.
const READ_LIMIT: Duration = Duration::from_secs(60);

/// One `read` that retries `EINTR`. std's `read` hands an interrupted call back
/// as an error with no data, and a signal (a child's exit, the runner's
/// `SIGCHLD`) interrupts a blocked read under load. A timeout is not retried: it
/// is the caller's answer, and it returns as the error it is.
fn read_retrying(reader: &mut impl Read, buf: &mut [u8]) -> std::io::Result<usize> {
    loop {
        match reader.read(buf) {
            Err(err) if err.kind() == ErrorKind::Interrupted => {}
            other => return other,
        }
    }
}

/// One message the server sent.
#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    Text(String),
    Binary(Vec<u8>),
    /// A close frame: its code (`1005` when it carries none) and its reason.
    Close(u16, String),
}

/// A failed read from the server. A read whose time limit passed with nothing to
/// read is [`WireError::Timeout`], told apart from every other failure, so a wait loop
/// retries only the first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WireError {
    /// The read's time limit passed with nothing arriving.
    Timeout(String),
    /// Anything else: the server closed, sent a frame the leg does not expect, or an
    /// I/O error.
    Failed(String),
}

impl WireError {
    /// Whether this is a read that timed out, rather than a failure.
    pub fn is_timeout(&self) -> bool {
        matches!(self, Self::Timeout(_))
    }
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Timeout(text) | Self::Failed(text) => f.write_str(text),
        }
    }
}

/// The server's answer to the upgrade request: the status, and the head verbatim.
pub struct Answer {
    pub status: u16,
    pub head: String,
}

/// An open websocket on the wire.
pub struct Socket {
    stream: TcpStream,
    pending: Vec<u8>,
}

/// Builds one frame with a final fragment: `opcode`, `payload`, masked with
/// [`MASK`] when `masked`, and an unmasked frame exactly as a server writes one.
pub fn frame(opcode: u8, payload: &[u8], masked: bool) -> Vec<u8> {
    let mut out = vec![0x80 | opcode];
    let mask_bit = if masked { 0x80 } else { 0x00 };
    match payload.len() {
        len if len < 126 => out.push(mask_bit | len as u8),
        len if len <= usize::from(u16::MAX) => {
            out.push(mask_bit | 126);
            out.extend_from_slice(&(len as u16).to_be_bytes());
        }
        len => {
            out.push(mask_bit | 127);
            out.extend_from_slice(&(len as u64).to_be_bytes());
        }
    }
    if masked {
        out.extend_from_slice(&MASK);
        out.extend(
            payload
                .iter()
                .enumerate()
                .map(|(index, byte)| byte ^ MASK[index % 4]),
        );
    } else {
        out.extend_from_slice(payload);
    }
    out
}

/// Sends the upgrade on a fresh connection to `port`, with `headers` added to the
/// handshake, and returns the answer. A `101` also yields the open socket.
pub fn upgrade(
    port: u16,
    path: &str,
    headers: &[(&str, &str)],
) -> Result<(Answer, Option<Socket>), String> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
        .map_err(|err| format!("connect to 127.0.0.1:{port}: {err}"))?;
    stream
        .set_read_timeout(Some(READ_LIMIT))
        .map_err(|err| format!("read timeout: {err}"))?;
    let mut request = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\n\
         Connection: Upgrade\r\nSec-WebSocket-Key: {KEY}\r\nSec-WebSocket-Version: 13\r\n"
    );
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    stream
        .write_all(request.as_bytes())
        .map_err(|err| format!("write the handshake: {err}"))?;

    let mut raw = Vec::new();
    let split = loop {
        if let Some(at) = raw.windows(4).position(|window| window == b"\r\n\r\n") {
            break at;
        }
        let mut chunk = [0u8; 1024];
        let got = read_retrying(&mut stream, &mut chunk)
            .map_err(|err| format!("read the handshake answer: {err}"))?;
        if got == 0 {
            return Err(format!(
                "the server closed before answering: {:?}",
                String::from_utf8_lossy(&raw)
            ));
        }
        raw.extend_from_slice(&chunk[..got]);
    };
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| format!("no status line in {head:?}"))?;
    if status != 101 {
        return Ok((Answer { status, head }, None));
    }
    let socket = Socket {
        stream,
        pending: raw[split + 4..].to_vec(),
    };
    Ok((Answer { status, head }, Some(socket)))
}

/// Upgrades `path` on `port` and asserts the `101` with the RFC 6455 accept for
/// [`KEY`]. Returns the open socket; any other answer is an error that names it.
pub fn open_accepted(port: u16, path: &str, headers: &[(&str, &str)]) -> Result<Socket, String> {
    let (answer, socket) = upgrade(port, path, headers)?;
    if answer.status != 101 {
        return Err(format!(
            "{path} answered {} rather than 101:\n{}",
            answer.status, answer.head
        ));
    }
    if !answer
        .head
        .contains(&format!("Sec-WebSocket-Accept: {ACCEPT}"))
    {
        return Err(format!("the 101 has no RFC 6455 accept:\n{}", answer.head));
    }
    socket.ok_or_else(|| "a 101 with no socket".to_owned())
}

impl Socket {
    /// Sets how long a read may wait; `None` waits for ever.
    pub fn set_read_timeout(&self, limit: Option<Duration>) -> Result<(), String> {
        self.stream
            .set_read_timeout(limit)
            .map_err(|err| format!("read timeout: {err}"))
    }

    /// Sends one masked message of `opcode`.
    pub fn send(&mut self, opcode: u8, payload: &[u8]) -> Result<(), String> {
        self.send_raw(&frame(opcode, payload, true))
    }

    pub fn send_text(&mut self, text: &str) -> Result<(), String> {
        self.send(OP_TEXT, text.as_bytes())
    }

    pub fn send_binary(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.send(OP_BINARY, bytes)
    }

    /// Writes `bytes` exactly as given, for a frame no client may send.
    pub fn send_raw(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.stream
            .write_all(bytes)
            .map_err(|err| format!("write: {err}"))
    }

    /// The next data or close message. Pings and pongs are skipped, and no ping is
    /// answered: a client that reads this way stops answering, as a dead peer does.
    pub fn next(&mut self) -> Result<Msg, WireError> {
        self.next_message(false)
    }

    /// The next data or close message, answering each ping with a pong of its
    /// payload, as a browser does (RFC 6455 §5.5.3).
    pub fn next_answering(&mut self) -> Result<Msg, WireError> {
        self.next_message(true)
    }

    fn next_message(&mut self, answer: bool) -> Result<Msg, WireError> {
        loop {
            let (opcode, payload) = self.read_frame()?;
            return match opcode {
                OP_TEXT => Ok(Msg::Text(String::from_utf8_lossy(&payload).into_owned())),
                OP_BINARY => Ok(Msg::Binary(payload)),
                OP_CLOSE => {
                    let code = match payload.get(..2) {
                        Some(bytes) => u16::from_be_bytes([bytes[0], bytes[1]]),
                        None => 1005,
                    };
                    let reason = String::from_utf8_lossy(payload.get(2..).unwrap_or(&[]));
                    Ok(Msg::Close(code, reason.into_owned()))
                }
                OP_PING if answer => {
                    self.send_raw(&frame(OP_PONG, &payload, true))
                        .map_err(WireError::Failed)?;
                    continue;
                }
                OP_PING | OP_PONG => continue,
                other => Err(WireError::Failed(format!(
                    "the server sent opcode {other:#x}"
                ))),
            };
        }
    }

    /// Answers the server's pings for `within`, then returns. A data or close frame
    /// in that time is a failure: the caller expects only pings. Answering keeps the
    /// connection as a browser does, so a heartbeat that gets its pongs stays up.
    pub fn answer_pings_for(&mut self, within: Duration) -> Result<(), WireError> {
        let deadline = Instant::now() + within;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            self.stream
                .set_read_timeout(Some(left))
                .map_err(|err| WireError::Failed(format!("read timeout: {err}")))?;
            match self.read_frame() {
                Ok((OP_PING, payload)) => {
                    self.send_raw(&frame(OP_PONG, &payload, true))
                        .map_err(WireError::Failed)?;
                }
                Ok((opcode, _)) => {
                    return Err(WireError::Failed(format!(
                        "expected only pings, got opcode {opcode:#x}"
                    )));
                }
                Err(err) if err.is_timeout() => return Ok(()),
                Err(err) => return Err(err),
            }
        }
    }

    /// Waits for the server to close the TCP connection, reading and discarding
    /// whatever it still sends, for at most `within`. Returns once it is closed.
    pub fn wait_for_eof(&mut self, within: Duration) -> Result<(), String> {
        self.stream
            .set_read_timeout(Some(within))
            .map_err(|err| format!("read timeout: {err}"))?;
        let mut chunk = [0u8; 4096];
        loop {
            match read_retrying(&mut self.stream, &mut chunk) {
                Ok(0) => return Ok(()),
                Ok(_) => {}
                Err(err) if err.kind() == ErrorKind::ConnectionReset => return Ok(()),
                Err(err) => {
                    return Err(format!("the server did not close within {within:?}: {err}"));
                }
            }
        }
    }

    /// The next message, which must be a close frame; its code is returned.
    pub fn expect_close(&mut self) -> Result<u16, WireError> {
        match self.next()? {
            Msg::Close(code, _) => Ok(code),
            other => Err(WireError::Failed(format!(
                "expected a close frame, got {other:?}"
            ))),
        }
    }

    /// One whole frame. Bytes are only drained once the frame is complete, so a read
    /// that times out part-way leaves the stream intact for the next call.
    fn read_frame(&mut self) -> Result<(u8, Vec<u8>), WireError> {
        self.fill(2)?;
        let (head_len, len) = match self.pending[1] & 0x7f {
            126 => {
                self.fill(4)?;
                let bytes = [self.pending[2], self.pending[3]];
                (4, u64::from(u16::from_be_bytes(bytes)))
            }
            127 => {
                self.fill(10)?;
                let mut bytes = [0u8; 8];
                bytes.copy_from_slice(&self.pending[2..10]);
                (10, u64::from_be_bytes(bytes))
            }
            short => (2, u64::from(short)),
        };
        let len = usize::try_from(len)
            .map_err(|_| WireError::Failed(format!("a frame of {len} bytes")))?;
        self.fill(head_len + len)?;
        let frame: Vec<u8> = self.pending.drain(..head_len + len).collect();
        if frame[0] & 0x80 == 0 {
            return Err(WireError::Failed(
                "the server sent a fragment, which the leg does not expect".into(),
            ));
        }
        if frame[1] & 0x80 != 0 {
            return Err(WireError::Failed(
                "the server masked a frame, which RFC 6455 §5.1 forbids".into(),
            ));
        }
        Ok((frame[0] & 0x0f, frame[head_len..].to_vec()))
    }

    /// Reads until at least `count` bytes are pending; nothing is drained.
    fn fill(&mut self, count: usize) -> Result<(), WireError> {
        while self.pending.len() < count {
            let mut chunk = [0u8; 4096];
            let got = read_retrying(&mut self.stream, &mut chunk).map_err(|err| {
                let text = err.to_string();
                if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) {
                    WireError::Timeout(text)
                } else {
                    WireError::Failed(format!("read: {text}"))
                }
            })?;
            if got == 0 {
                return Err(WireError::Failed("the server closed the connection".into()));
            }
            self.pending.extend_from_slice(&chunk[..got]);
        }
        Ok(())
    }
}
