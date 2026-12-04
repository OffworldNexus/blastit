//! The Python view's `COST` frames over a real socket (ADR-0018, point 7).
//!
//! The serve loop runs on a real `UnixStream` pair, against an interpreter this
//! test attaches to itself, and the test plays the scheduler: it writes
//! `REQ_HEAD`/`REQ_END` and reads back every frame the view sends. Nothing is
//! mocked: the app is Python source the test compiles, and the CPU it spends
//! is the CPU the interpreter's own thread clock reports.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use blastit_frame::{Decoder, DoneOutcome, Frame, Limits, ReqHead, Scheme, encode};
use blastit_view_python::{Python, WsgiConfig, serve};
use pyo3::prelude::*;
use pyo3::types::PyDict;

/// Two requests: `/burn` spins the thread for a while before its `start_response`,
/// and `/sleep` waits on the wall clock only.
const SOURCE: &str = r#"
import time

def app(environ, start_response):
    if environ["PATH_INFO"] == "/burn":
        total = 0
        for i in range(3_000_000):
            total += i
    else:
        time.sleep(0.2)
    start_response("200 OK", [("Content-Type", "text/plain")])
    return [b"ok"]
"#;

/// Compiles `SOURCE` and returns its `app` callable.
fn load_app(py: Python<'_>) -> PyResult<Py<PyAny>> {
    let globals = PyDict::new(py);
    let exec = py.import("builtins")?.getattr("exec")?;
    exec.call1((SOURCE, &globals))?;
    Ok(globals.get_item("app")?.expect("app is defined").unbind())
}

/// A `GET` for `target` on stream `id`, followed by its end of body.
fn request(target: &[u8], id: u32) -> Vec<u8> {
    let head = ReqHead {
        method: b"GET".to_vec(),
        target: target.to_vec(),
        headers: Vec::new(),
        remote_addr: "127.0.0.1".to_owned(),
        scheme: Scheme::Http,
        server_name: "localhost".to_owned(),
        server_port: 80,
        peer_addr: "127.0.0.1:1".to_owned(),
    };
    let mut wire = Vec::new();
    encode(&Frame::ReqHead(head), id, &mut wire).expect("encodes");
    encode(&Frame::ReqEnd, id, &mut wire).expect("encodes");
    wire
}

/// Sends one request and returns every frame of its stream, up to its `DONE`.
fn drive(chan: &mut UnixStream, target: &[u8], id: u32) -> Vec<Frame> {
    chan.write_all(&request(target, id)).expect("writes");
    let mut decoder = Decoder::new(Limits::default());
    let mut frames = Vec::new();
    let mut buf = vec![0u8; 8192];
    loop {
        while let Some((seen, frame)) = decoder.next_frame().expect("decodes") {
            if seen != id {
                continue;
            }
            let done = matches!(
                frame,
                Frame::Done {
                    outcome: DoneOutcome::Completed
                }
            );
            frames.push(frame);
            if done {
                return frames;
            }
        }
        let read = chan.read(&mut buf).expect("reads");
        assert!(read > 0, "the view closed its channel mid-request");
        decoder.push(&buf[..read]);
    }
}

/// The `COST` frames of a stream, in order.
fn costs(frames: &[Frame]) -> Vec<u64> {
    frames
        .iter()
        .filter_map(|frame| match frame {
            Frame::Cost { cpu_ns } => Some(*cpu_ns),
            _ => None,
        })
        .collect()
}

#[test]
fn a_handler_that_burns_cpu_streams_it_before_its_head_and_one_that_sleeps_streams_none() {
    let (mut scheduler, view) = UnixStream::pair().expect("a socket pair");
    scheduler
        .set_read_timeout(Some(Duration::from_secs(60)))
        .expect("a read timeout");
    let server = std::thread::spawn(move || {
        Python::attach(|py| {
            let app = load_app(py).expect("the app compiles");
            serve(py, view, app, WsgiConfig::for_route("app"))
        })
    });

    // The burn: its CPU is spent before `start_response`, so the first frame of
    // the stream is a `COST` carrying it, ahead of the `RESP_HEAD`.
    let burn = drive(&mut scheduler, b"/burn", 1);
    match burn.first() {
        Some(Frame::Cost { cpu_ns }) => assert!(
            *cpu_ns >= 5_000_000,
            "a 3M-iteration loop streamed only {cpu_ns} ns of CPU"
        ),
        other => panic!("the burn did not stream its CPU first: {other:?}"),
    }
    let head = burn
        .iter()
        .position(|frame| matches!(frame, Frame::RespHead(_)))
        .expect("the burn answered with a head");
    assert!(
        burn[..head]
            .iter()
            .any(|frame| matches!(frame, Frame::Cost { .. })),
        "no COST came before RESP_HEAD: {burn:?}"
    );
    assert!(
        burn.iter()
            .any(|frame| matches!(frame, Frame::RespEnd | Frame::RespEndCost { .. })),
        "the burn never ended its response: {burn:?}"
    );

    // The sleep: 200 ms of wall time and almost no CPU, so the stream's `COST`
    // frames add up to far less than the wall time it waited.
    let sleep = drive(&mut scheduler, b"/sleep", 2);
    let slept: u64 = costs(&sleep).iter().sum();
    assert!(
        slept < 20_000_000,
        "a handler that only sleeps streamed {slept} ns of CPU"
    );

    scheduler
        .shutdown(std::net::Shutdown::Write)
        .expect("shuts down");
    server
        .join()
        .expect("the serve thread did not panic")
        .expect("serve returns cleanly once the scheduler is gone");
}
