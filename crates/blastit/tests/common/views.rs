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

/// One parsed response: the status and everything after the blank line.
#[derive(Debug)]
pub struct Response {
    /// The status code from the first line.
    pub status: u16,
    /// The body exactly as it arrived (these fixtures declare a length).
    pub body: String,
}

/// One `GET`/`POST`, or `None` while the boot does not answer.
///
/// A response is only an answer when its status line parses: a connection the
/// listener accepted before the boot reached `ready`, and a read that timed out
/// mid-body, both stay `None` so a wait retries instead of grading a status the
/// server never sent.
pub fn request(port: u16, method: &str, path: &str) -> Option<Response> {
    request_with(port, method, path, &[], None)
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
    let mut head = format!("{method} {target} HTTP/1.1\r\nHost: 127.0.0.1\r\n");
    for (name, value) in headers {
        head.push_str(name);
        head.push_str(": ");
        head.push_str(value);
        head.push_str("\r\n");
    }
    if let Some(body) = body {
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    head.push_str("Connection: close\r\n\r\n");
    let mut wire = head.into_bytes();
    if let Some(body) = body {
        wire.extend_from_slice(body.as_bytes());
    }
    round_trip(port, &wire, REQUEST_TIMEOUT)
}

/// Sends `wire`, one request its caller has framed, on a fresh connection, and reads
/// the answer to end of stream. A write that fails is the server answering before the
/// request is all sent (see [`request_with`]), so the answer is read either way.
/// `None` while the boot does not answer, or when no answer parses.
pub fn round_trip(port: u16, wire: &[u8], read: Duration) -> Option<Response> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).ok()?;
    stream.set_read_timeout(Some(read)).ok()?;
    let _ = stream.write_all(wire);
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).ok()?;
    parse(&String::from_utf8_lossy(&raw))
}

/// The status and body of one raw response. A chunked body is decoded, so the body a
/// leg reads is the application's bytes whatever framing the view chose.
fn parse(raw: &str) -> Option<Response> {
    let (head, body) = raw.split_once("\r\n\r\n")?;
    let status = head
        .lines()
        .next()?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()?;
    let chunked = head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked");
    let body = if chunked {
        dechunk(body)?
    } else {
        body.to_owned()
    };
    Some(Response { status, body })
}

/// The body of a chunked response with its chunk framing removed, or `None` when the
/// framing is malformed.
fn dechunk(mut rest: &str) -> Option<String> {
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
