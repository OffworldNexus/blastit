//! One loopback HTTP client, one request burst and the calibration the
//! concurrency legs read, kept once.
//!
//! `crates/blastit/tests/e2e_dev.rs` measures the same promise for both
//! runtimes — four 200 ms requests at once against a serialized control measured
//! in the same function — so the numbers, the client and its parsing live here
//! instead of in two copies that drift. No mock: every request is a real
//! `TcpStream` to a real boot, and a response only counts when its status line
//! parses.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
#[cfg(any(feature = "python", feature = "php"))]
use std::sync::{Arc, Barrier};
use std::time::Duration;
#[cfg(any(feature = "python", feature = "php"))]
use std::time::Instant;

/// How many requests a wall-clock leg sends at once: `ADR-0015`'s promise is
/// about four.
#[cfg(any(feature = "python", feature = "php"))]
pub const WIDTH: usize = 4;

/// How long one request may take once the port accepts connections.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

/// The serialized floor: four 200 ms requests, one at a time.
#[cfg(feature = "python")]
pub const CONTROL_FLOOR: Duration = Duration::from_millis(800);

/// How much faster than the serialized control the parallel leg must be, so a
/// fast host cannot pass on its own speed (`ADR-0015`'s measured promise is a
/// comparison, not a constant).
#[cfg(feature = "python")]
pub const CONTROL_MARGIN: Duration = Duration::from_millis(400);

/// One parsed response: the status, the head (status line and headers) and the body.
#[derive(Debug)]
pub struct Response {
    /// The status code from the first line.
    pub status: u16,
    /// The status line and the headers, exactly as they arrived.
    pub head: String,
    /// The body exactly as it arrived (these fixtures declare a length).
    pub body: String,
}

impl Response {
    /// The value of the header `name` (matched without case), trimmed, or `None` when
    /// the head has no such header.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().skip(1).find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.trim().eq_ignore_ascii_case(name).then(|| value.trim())
        })
    }
}

/// One `GET`/`POST`, or `None` while the boot does not answer.
///
/// A response is only an answer when its status line parses: a connection the
/// listener accepted before the boot reached `ready`, and a read that timed out
/// mid-body, both stay `None` so a wait retries instead of grading a status the
/// server never sent.
pub fn request(port: u16, method: &str, path: &str) -> Option<Response> {
    try_request(port, method, path).ok()
}

/// [`request`] with the reason it got no answer: the step that failed, and what had
/// arrived before it (see [`try_round_trip`]).
pub fn try_request(port: u16, method: &str, path: &str) -> Result<Response, String> {
    let wire = frame("127.0.0.1", method, path, &[], Body::Empty);
    try_round_trip(port, &wire, REQUEST_TIMEOUT)
}

/// One request that also carries `headers` and an optional body, or `None` while
/// the boot does not answer.
///
/// The adversarial legs (`php2shell`, header smuggling) need to put bytes where
/// a CGI handler might mistake them for arguments, so the client — not the case —
/// owns the framing: `Host`, `Content-Length` and `Connection: close` are written
/// here, and everything else is the caller's.
///
/// A body the scheduler refuses past its cap is answered before the client has
/// finished writing, so a write error is that answer arriving early and not a
/// harness failure: the response is read either way.
pub fn request_with(
    port: u16,
    method: &str,
    target: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> Option<Response> {
    let body = match body {
        Some(text) => Body::Length(text.as_bytes()),
        None => Body::Empty,
    };
    let wire = frame("127.0.0.1", method, target, headers, body);
    round_trip(port, &wire, REQUEST_TIMEOUT)
}

/// How a request's body is framed on the wire.
#[derive(Clone, Copy)]
pub enum Body<'a> {
    /// No body, and no `Content-Length`.
    Empty,
    /// The bytes, with a `Content-Length` header.
    Length(&'a [u8]),
    /// The bytes as one chunk and the last chunk. Only a caller that asks for it chunks:
    /// a `Transfer-Encoding` header alone does not, so a smuggling leg can send both
    /// framings on purpose.
    Chunked(&'a [u8]),
}

/// One request as a client writes it: the request line, `Host: host`, the caller's
/// `headers`, the body's framing (see [`Body`]), `Connection: close`, and the body.
pub fn frame(
    host: &str,
    method: &str,
    target: &str,
    headers: &[(&str, &str)],
    body: Body,
) -> Vec<u8> {
    let mut head = format!("{method} {target} HTTP/1.1\r\nHost: {host}\r\n");
    for (name, value) in headers {
        head.push_str(name);
        head.push_str(": ");
        head.push_str(value);
        head.push_str("\r\n");
    }
    let data = match body {
        Body::Empty => Vec::new(),
        Body::Length(data) => {
            head.push_str(&format!("Content-Length: {}\r\n", data.len()));
            data.to_vec()
        }
        Body::Chunked(data) => chunk(data),
    };
    head.push_str("Connection: close\r\n\r\n");
    let mut wire = head.into_bytes();
    wire.extend_from_slice(&data);
    wire
}

/// The body as one chunk, then the last chunk.
fn chunk(data: &[u8]) -> Vec<u8> {
    let mut out = format!("{:x}\r\n", data.len()).into_bytes();
    out.extend_from_slice(data);
    out.extend_from_slice(b"\r\n0\r\n\r\n");
    out
}

/// Sends `wire`, one request its caller has framed, on a fresh connection, and reads
/// the answer to end of stream. A write that fails is the server answering before the
/// request is all sent (see [`request_with`]), so the answer is read either way.
/// `None` while the boot does not answer, or when no answer parses.
pub fn round_trip(port: u16, wire: &[u8], read: Duration) -> Option<Response> {
    try_round_trip(port, wire, read).ok()
}

/// [`round_trip`] with the reason no answer came back: the connect, the read or the parse
/// that failed. A read failure names the `io::Error` kind and message and how many bytes
/// had arrived; a parse failure names what arrived.
pub fn try_round_trip(port: u16, wire: &[u8], read: Duration) -> Result<Response, String> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2))
        .map_err(|err| format!("connect to {addr} failed ({:?}: {err})", err.kind()))?;
    stream
        .set_read_timeout(Some(read))
        .map_err(|err| format!("set the read timeout on {addr} failed: {err}"))?;
    let _ = stream.write_all(wire);
    let mut raw = Vec::new();
    if let Err(err) = stream.read_to_end(&mut raw) {
        return Err(format!(
            "read from {addr} failed after {} bytes ({:?}: {err}): {}",
            raw.len(),
            err.kind(),
            excerpt(&raw)
        ));
    }
    parse(&String::from_utf8_lossy(&raw))
        .map_err(|err| format!("the answer from {addr} is not HTTP: {err}"))
}

/// The status and body of one raw response, or why it does not parse: no end of head, no
/// status code on the status line, or a malformed chunked body, each with the first 200
/// bytes of the answer. A chunked body is decoded, so the body a leg reads is the
/// application's bytes whatever framing the view chose.
pub fn parse(raw: &str) -> Result<Response, String> {
    let Some((head, body)) = raw.split_once("\r\n\r\n") else {
        return Err(format!("no end of head: {}", excerpt(raw.as_bytes())));
    };
    let status: u16 = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .ok_or_else(|| {
            format!(
                "the status line does not parse: {}",
                excerpt(raw.as_bytes())
            )
        })?;
    let chunked = head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked");
    let body = if chunked {
        dechunk(body)
            .ok_or_else(|| format!("the chunked body is malformed: {}", excerpt(raw.as_bytes())))?
    } else {
        body.to_owned()
    };
    Ok(Response {
        status,
        head: head.to_owned(),
        body,
    })
}

/// The first 200 bytes of `raw`, lossy and escaped, for a failure message.
fn excerpt(raw: &[u8]) -> String {
    let shown = raw.get(..raw.len().min(200)).unwrap_or(raw);
    format!("{:?}", String::from_utf8_lossy(shown))
}

/// The body of a chunked response with its chunk framing removed, or `None` when the
/// framing is malformed.
pub fn dechunk(mut rest: &str) -> Option<String> {
    let mut out = String::new();
    loop {
        let (size_line, after) = rest.split_once("\r\n")?;
        let size = usize::from_str_radix(size_line.trim(), 16).ok()?;
        if size == 0 {
            return Some(out);
        }
        out.push_str(after.get(..size)?);
        rest = after.get(size..)?.strip_prefix("\r\n")?;
    }
}

/// The client half of a boot: only the port, so request threads need no lock on
/// the process the main thread owns.
#[cfg(any(feature = "python", feature = "php"))]
#[derive(Clone, Copy)]
pub struct Client {
    /// The port `blastit dev` bound.
    pub port: u16,
}

#[cfg(any(feature = "python", feature = "php"))]
impl Client {
    /// One request that must be answered.
    pub fn request(&self, method: &str, path: &str) -> Response {
        request(self.port, method, path)
            .unwrap_or_else(|| panic!("no answer to {method} {path} on 127.0.0.1:{}", self.port))
    }

    /// One `GET` that must be answered.
    pub fn get(&self, path: &str) -> Response {
        self.request("GET", path)
    }
}

/// Asserts a `200`, failing with what the server actually said.
pub fn assert_200(what: &str, response: &Response) {
    assert_eq!(
        response.status, 200,
        "{what}: expected a `200`, got {}:\n{}",
        response.status, response.body
    );
}

/// One `GET` per path **released together**: a barrier of `paths.len() + 1`, so
/// the clock starts before the first request can leave.
#[cfg(any(feature = "python", feature = "php"))]
pub fn burst(client: Client, paths: &[String]) -> (Duration, Vec<Response>) {
    let barrier = Arc::new(Barrier::new(paths.len() + 1));
    let mut handles = Vec::with_capacity(paths.len());
    for path in paths {
        let barrier = Arc::clone(&barrier);
        let path = path.clone();
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            client.get(&path)
        }));
    }
    let started = Instant::now();
    barrier.wait();
    let bodies = handles
        .into_iter()
        .map(|handle| handle.join().expect("a request thread"))
        .collect();
    (started.elapsed(), bodies)
}
