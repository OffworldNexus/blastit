//! Per-flow CPU accounting seen from the wire (ADR-0018 point 7, #220): what a stream's
//! frames add up to, in the order the view sent them, the reads the cost suites share,
//! and the `ws` install they need. Every number here comes off real `view.chan` bytes.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use blastit_frame::{Frame, ReqHead, Scheme, WsMessage};

use super::{Reply, Wire};

/// One entry of a stream's wire order: a `COST` with the CPU it carries, or a frame's name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// A `COST`, with its nanoseconds.
    Cost(u64),
    /// Any other frame, by its name in the spec's vocabulary.
    Frame(&'static str),
}

/// The name of `frame` in the spec's vocabulary (`RESP_HEAD`, `WS_SEND`, ...).
pub fn frame_name(frame: &Frame) -> &'static str {
    match frame {
        Frame::RespHead(_) => "RESP_HEAD",
        Frame::RespBody(_) => "RESP_BODY",
        Frame::RespEnd => "RESP_END",
        Frame::RespAbort { .. } => "RESP_ABORT",
        Frame::Done { .. } => "DONE",
        Frame::WsAccept { .. } => "WS_ACCEPT",
        Frame::WsSend(_) => "WS_SEND",
        Frame::Window { .. } => "WINDOW",
        Frame::Cost { .. } => "COST",
        _ => "OTHER",
    }
}

/// Folds one frame of stream `id` into `reply`, keeping its wire order, and returns
/// whether it was the stream's DONE. A frame the HTTP and websocket cases never expect
/// is an error.
pub fn apply(reply: &mut Reply, id: u32, frame: Frame) -> Result<bool, String> {
    let step = match &frame {
        Frame::Cost { cpu_ns } => Step::Cost(*cpu_ns),
        other => Step::Frame(frame_name(other)),
    };
    reply.steps.push(step);
    match frame {
        Frame::Cost { cpu_ns } => reply.cost = reply.cost.saturating_add(cpu_ns),
        Frame::RespHead(head) => {
            reply.status = head.status;
            reply.headers = head
                .headers
                .iter()
                .map(|(name, value)| {
                    (
                        String::from_utf8_lossy(name).into_owned(),
                        String::from_utf8_lossy(value).into_owned(),
                    )
                })
                .collect();
        }
        Frame::RespBody(bytes) => reply.body.extend_from_slice(&bytes),
        Frame::RespAbort { .. } => reply.aborted = true,
        Frame::Done { outcome } => {
            reply.done = Some(outcome);
            return Ok(true);
        }
        Frame::RespEnd | Frame::Window { .. } | Frame::WsAccept { .. } | Frame::WsSend(_) => {}
        other => return Err(format!("stream {id}: unexpected {other:?}")),
    }
    Ok(false)
}

/// Reads the frames of every stream in `ids` until each has its DONE, and returns the
/// replies in `ids` order. A frame of a stream after its DONE, or of a stream not in
/// `ids`, is an error: nothing may follow a DONE.
pub fn replies(wire: &mut Wire, ids: &[u32]) -> Result<Vec<Reply>, String> {
    let mut replies: Vec<Reply> = ids.iter().map(|_| Reply::default()).collect();
    let mut finished = vec![false; ids.len()];
    while finished.iter().any(|done| !done) {
        let (id, frame) = wire.recv()?;
        let Some(slot) = ids.iter().position(|&want| want == id) else {
            return Err(format!(
                "the view sent {} on stream {id}, which this case did not open",
                frame_name(&frame)
            ));
        };
        if finished[slot] {
            return Err(format!(
                "the view sent {} on stream {id} after its DONE",
                frame_name(&frame)
            ));
        }
        finished[slot] = apply(&mut replies[slot], id, frame)?;
    }
    Ok(replies)
}

/// Folds stream `id`'s frames into `reply` until one named `until` has arrived, or its DONE.
pub fn read_until(wire: &mut Wire, id: u32, reply: &mut Reply, until: &str) -> Result<(), String> {
    loop {
        let (got, frame) = wire.recv()?;
        if got != id {
            return Err(format!("the view sent on stream {got}, not {id}"));
        }
        let name = frame_name(&frame);
        let done = apply(reply, id, frame)?;
        if done || name == until {
            return Ok(());
        }
    }
}

/// The CPU of the `COST` frames that come before the first frame named `name`.
pub fn cost_before(reply: &Reply, name: &str) -> Result<u64, String> {
    let mut total = 0_u64;
    for step in &reply.steps {
        match step {
            Step::Cost(ns) => total = total.saturating_add(*ns),
            Step::Frame(seen) if *seen == name => return Ok(total),
            Step::Frame(_) => {}
        }
    }
    Err(format!("no {name} in the stream: {:?}", reply.steps))
}

/// The CPU of the `COST` frames after the first frame named `name`, up to the DONE.
pub fn cost_after(reply: &Reply, name: &str) -> Result<u64, String> {
    let at = reply
        .steps
        .iter()
        .position(|step| matches!(step, Step::Frame(seen) if *seen == name))
        .ok_or_else(|| format!("no {name} in the stream: {:?}", reply.steps))?;
    Ok(reply.steps[at..]
        .iter()
        .filter_map(|step| match step {
            Step::Cost(ns) => Some(*ns),
            Step::Frame(_) => None,
        })
        .fold(0, u64::saturating_add))
}

/// Every `COST` is immediately followed by a frame or by the DONE, and the stream's last
/// step is its DONE: a COST never stands alone, and nothing follows the DONE.
pub fn cost_precedes_a_frame(reply: &Reply) -> Result<(), String> {
    for pair in reply.steps.windows(2) {
        if let [Step::Cost(_), Step::Cost(_)] = pair {
            return Err(format!("two COST frames in a row: {:?}", reply.steps));
        }
    }
    match reply.steps.last() {
        Some(Step::Frame("DONE")) => {}
        other => return Err(format!("the stream does not end at DONE: {other:?}")),
    }
    let dones = reply
        .steps
        .iter()
        .filter(|step| matches!(step, Step::Frame("DONE")))
        .count();
    if dones != 1 {
        return Err(format!(
            "the stream has {dones} DONE frames: {:?}",
            reply.steps
        ));
    }
    Ok(())
}

/// The CPU an app's answer measured, from its `{"spun": <ns>}` body.
pub fn spun(reply: &Reply) -> Result<u64, String> {
    let text = String::from_utf8_lossy(&reply.body).into_owned();
    let value = text
        .strip_prefix("{\"spun\":")
        .and_then(|rest| rest.strip_suffix('}'))
        .ok_or_else(|| format!("the app answered {text:?}, not a measurement"))?;
    value
        .trim()
        .parse::<u64>()
        .map_err(|err| format!("the measured CPU {value:?}: {err}"))
}

/// A `WS_CONNECT` for `target`, a plain upgrade offering no subprotocol.
pub fn ws_connect(target: &str) -> Frame {
    Frame::WsConnect {
        head: ReqHead {
            method: b"GET".to_vec(),
            target: target.as_bytes().to_vec(),
            headers: vec![
                (b"host".to_vec(), b"app.test".to_vec()),
                (b"upgrade".to_vec(), b"websocket".to_vec()),
                (b"connection".to_vec(), b"Upgrade".to_vec()),
                (b"sec-websocket-version".to_vec(), b"13".to_vec()),
                (
                    b"sec-websocket-key".to_vec(),
                    b"dGhlIHNhbXBsZSBub25jZQ==".to_vec(),
                ),
            ],
            remote_addr: "203.0.113.7".to_owned(),
            scheme: Scheme::Http,
            server_name: "app.test".to_owned(),
            server_port: 80,
            peer_addr: "127.0.0.1:50000".to_owned(),
        },
        subprotocols: Vec::new(),
    }
}

/// A text `WS_RECV` for the view.
pub fn ws_text(text: &str) -> Frame {
    Frame::WsRecv(WsMessage::Text(text.to_owned()))
}

/// The directory `ws` and `@hono/node-ws` are installed in: the locked `node-ws`
/// fixture, installed once per run by `npm ci` (the way `critical_node_ws` installs it).
pub fn ws_libs() -> Result<PathBuf, String> {
    const MARKER: &str = "node_modules/@hono/node-ws/package.json";
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("node-ws-install");
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/node-ws");
    if !dir.join(MARKER).is_file() {
        // A cache of `npm ci`, not a case's evidence: a half-installed tree from an
        // interrupted run is replaced so the install starts clean.
        #[expect(
            clippy::disallowed_methods,
            reason = "a reinstalled npm cache is not a case's evidence"
        )]
        let _ = fs::remove_dir_all(&dir);
        blastit_testkit::fs::create_dirs(&dir)
            .map_err(|err| format!("create {}: {err}", dir.display()))?;
        for name in ["package.json", "package-lock.json"] {
            fs::copy(fixture.join(name), dir.join(name))
                .map_err(|err| format!("copy {name}: {err}"))?;
        }
        let status = Command::new("npm")
            .args(["ci", "--no-audit", "--no-fund"])
            .current_dir(&dir)
            .status()
            .map_err(|err| format!("run npm: {err}"))?;
        if !status.success() {
            return Err(format!("npm ci failed in {}", dir.display()));
        }
    }
    Ok(dir)
}
