//! The Node-API surface the bootstrap calls: a thin glue over [`crate::codec`],
//! [`crate::ws`] and the notice wait in [`crate::notice`].
//!
//! Each codec function returns the bytes to write to `view.chan` (or to the socket `ws`
//! reads), or throws with the codec's one-line reason. None of them reads a
//! descriptor or a clock. The one exception is [`watch_readable`], which waits on a
//! descriptor the bootstrap names, on a thread of its own, and never reads from it.

use blastit_frame::{Frame, Limits, ReqHead, Scheme, WsMessage};
use napi::Env;
use napi::bindgen_prelude::{Buffer, Function};
use napi::threadsafe_function::ThreadsafeFunctionCallMode;
use napi_derive::napi;

use crate::codec::{self, Channel};
use crate::notice;
use crate::ws::{self, Outbound, OutboundParser};

/// Calls `on_ready(readable)` once, when `fd` has input to read, and then stops.
///
/// The wait runs on a thread the shim starts, so the event loop is never blocked. The
/// callback gets `1` when the descriptor is readable, and `0` when it cannot be waited
/// on (it hung up, or is not open).
///
/// Each call arms one wait: a caller that wants the next wake calls again from the
/// callback. The thread holds no reference on the event loop, so a view waiting here
/// still exits when its channel closes.
///
/// # Errors
///
/// A negative descriptor, or a thread that cannot be started.
#[napi]
pub fn watch_readable(env: Env, fd: i32, on_ready: Function<'_, (), ()>) -> napi::Result<()> {
    if fd < 0 {
        return Err(fail("a descriptor is never negative"));
    }
    // A plain number, not a boolean: the bootstrap compares it strictly to `1`.
    let mut ready = on_ready
        .build_threadsafe_function::<u32>()
        .build_callback(|ctx| Ok(ctx.value))?;
    // The wait holds no reference on the event loop: the view's own channel keeps the
    // loop alive, and the bootstrap exits on that channel's end.
    #[allow(deprecated)]
    ready.unref(&env)?;
    std::thread::Builder::new()
        .name("blastit-notice".to_owned())
        .spawn(move || {
            let readable = u32::from(notice::wait_readable(fd));
            let _ = ready.call(readable, ThreadsafeFunctionCallMode::NonBlocking);
        })
        .map_err(|err| fail(err.to_string()))?;
    Ok(())
}

/// One scheduler frame as the bootstrap reads it. `kind` is the wire name, and
/// the other fields are set for the kinds that carry them.
#[napi(object)]
pub struct InFrame {
    /// The frame's wire name: `REQ_HEAD`, `REQ_BODY`, `REQ_END`, `CANCEL`,
    /// `WINDOW`, `WS_CONNECT`, `WS_RECV`, `WS_PONG` or `WS_DISCONNECT`.
    pub kind: String,
    /// The stream the frame belongs to.
    pub id: u32,
    /// Request method (`REQ_HEAD`, `WS_CONNECT`).
    pub method: Option<String>,
    /// Request target, query included (`REQ_HEAD`, `WS_CONNECT`).
    pub target: Option<String>,
    /// Headers as a flat `name, value, name, value, …` list (`REQ_HEAD`, `WS_CONNECT`).
    pub headers: Option<Vec<String>>,
    /// The client address the front end resolved (`REQ_HEAD`, `WS_CONNECT`).
    pub remote_addr: Option<String>,
    /// `http` or `https` (`REQ_HEAD`, `WS_CONNECT`).
    pub scheme: Option<String>,
    /// The `Host` value (`REQ_HEAD`, `WS_CONNECT`).
    pub server_name: Option<String>,
    /// The `Host` port (`REQ_HEAD`, `WS_CONNECT`).
    pub server_port: Option<u32>,
    /// The address of the socket the request arrived on (`REQ_HEAD`, `WS_CONNECT`).
    pub peer_addr: Option<String>,
    /// The subprotocols the client offered, in order (`WS_CONNECT`).
    pub subprotocols: Option<Vec<String>>,
    /// A body chunk (`REQ_BODY`), or a websocket message's or pong's data (`WS_RECV`, `WS_PONG`).
    pub body: Option<Buffer>,
    /// Whether a `WS_RECV` message is binary; text otherwise (`WS_RECV`).
    pub binary: Option<bool>,
    /// Credit granted (`WINDOW`).
    pub bytes: Option<u32>,
    /// The close code the scheduler settled on (`WS_DISCONNECT`).
    pub code: Option<u32>,
}

impl InFrame {
    fn bare(kind: &str, id: u32) -> Self {
        Self {
            kind: kind.to_owned(),
            id,
            method: None,
            target: None,
            headers: None,
            remote_addr: None,
            scheme: None,
            server_name: None,
            server_port: None,
            peer_addr: None,
            subprotocols: None,
            body: None,
            binary: None,
            bytes: None,
            code: None,
        }
    }

    /// The fields a request head carries, under `kind` (`REQ_HEAD` or `WS_CONNECT`).
    fn with_head(kind: &str, id: u32, head: ReqHead) -> Self {
        Self {
            method: Some(String::from_utf8_lossy(&head.method).into_owned()),
            target: Some(String::from_utf8_lossy(&head.target).into_owned()),
            headers: Some(
                head.headers
                    .iter()
                    .flat_map(|(name, value)| {
                        [
                            String::from_utf8_lossy(name).into_owned(),
                            String::from_utf8_lossy(value).into_owned(),
                        ]
                    })
                    .collect(),
            ),
            remote_addr: Some(head.remote_addr),
            scheme: Some(
                match head.scheme {
                    Scheme::Http => "http",
                    Scheme::Https => "https",
                }
                .to_owned(),
            ),
            server_name: Some(head.server_name),
            server_port: Some(u32::from(head.server_port)),
            peer_addr: Some(head.peer_addr),
            ..Self::bare(kind, id)
        }
    }

    fn from_frame(id: u32, frame: Frame) -> Self {
        match frame {
            Frame::ReqHead(head) => Self::with_head("REQ_HEAD", id, head),
            Frame::WsConnect { head, subprotocols } => Self {
                subprotocols: Some(subprotocols),
                ..Self::with_head("WS_CONNECT", id, head)
            },
            Frame::ReqBody(body) => Self {
                body: Some(Buffer::from(body)),
                ..Self::bare("REQ_BODY", id)
            },
            Frame::WsRecv(message) => {
                let (binary, data) = match message {
                    WsMessage::Text(text) => (false, text.into_bytes()),
                    WsMessage::Bytes(bytes) => (true, bytes),
                };
                Self {
                    body: Some(Buffer::from(data)),
                    binary: Some(binary),
                    ..Self::bare("WS_RECV", id)
                }
            }
            Frame::WsPong(data) => Self {
                body: Some(Buffer::from(data)),
                ..Self::bare("WS_PONG", id)
            },
            Frame::WsDisconnect { code } => Self {
                code: Some(u32::from(code)),
                ..Self::bare("WS_DISCONNECT", id)
            },
            Frame::Window { bytes } => Self {
                bytes: Some(bytes),
                ..Self::bare("WINDOW", id)
            },
            Frame::Cancel => Self::bare("CANCEL", id),
            _ => Self::bare("REQ_END", id),
        }
    }
}

/// The frame limits a view's `BLASTIT_FRAME_MAX` names, checked here so a bad value
/// is a refusal at construction, not a frame that is silently too large.
fn limits_of(max_frame: u32) -> napi::Result<Limits> {
    Limits::new(max_frame as usize).map_err(|err| fail(err.to_string()))
}

/// The inbound half of `view.chan`: bytes in, scheduler frames out.
#[napi]
pub struct Codec {
    channel: Channel,
}

#[napi]
impl Codec {
    /// A codec for frames of at most `max_frame` bytes: the view's
    /// `BLASTIT_FRAME_MAX`, passed in by the spawn.
    ///
    /// # Errors
    ///
    /// A limit the frame codec does not accept.
    #[napi(constructor)]
    pub fn new(max_frame: u32) -> napi::Result<Self> {
        Ok(Self {
            channel: Channel::with_limits(limits_of(max_frame)?),
        })
    }

    /// Appends bytes read from the channel.
    #[napi]
    pub fn feed(&mut self, data: Buffer) {
        self.channel.feed(data.as_ref());
    }

    /// Every complete frame buffered so far, in arrival order.
    ///
    /// # Errors
    ///
    /// A strict decode failure, or a frame a view never receives. The message
    /// names the failure only, never a payload.
    #[napi]
    pub fn drain(&mut self) -> napi::Result<Vec<InFrame>> {
        let mut frames = Vec::new();
        while let Some((id, frame)) = self.channel.next_inbound().map_err(fail)? {
            frames.push(InFrame::from_frame(id, frame));
        }
        Ok(frames)
    }
}

/// `READY` (`view.chan`, stream id 0): the bootstrap has imported the entry.
///
/// # Errors
///
/// Never in practice; the signature keeps every encoder uniform.
#[napi]
pub fn encode_ready() -> napi::Result<Buffer> {
    encode(&Frame::Ready, 0)
}

/// `RESP_HEAD`: the status, the reason and a flat `name, value, …` header list.
///
/// # Errors
///
/// A status outside `100..=999`, an odd header list, or a field too large.
#[napi]
pub fn encode_resp_head(
    id: u32,
    status: u32,
    reason: String,
    headers: Vec<String>,
) -> napi::Result<Buffer> {
    encode(
        &codec::resp_head(status, &reason, &headers).map_err(fail)?,
        id,
    )
}

/// `RESP_BODY`: one chunk of the response body.
///
/// # Errors
///
/// A chunk over the frame ceiling.
#[napi]
pub fn encode_resp_body(id: u32, body: Buffer) -> napi::Result<Buffer> {
    encode(&Frame::RespBody(body.to_vec()), id)
}

/// `RESP_END`: the response is complete.
///
/// # Errors
///
/// Never in practice.
#[napi]
pub fn encode_resp_end(id: u32) -> napi::Result<Buffer> {
    encode(&Frame::RespEnd, id)
}

/// `RESP_ABORT`: the response broke off after its head went out. `reason` is for
/// the scheduler's log and never reaches the client.
///
/// # Errors
///
/// Never in practice.
#[napi]
pub fn encode_resp_abort(id: u32, reason: Option<String>) -> napi::Result<Buffer> {
    encode(
        &Frame::RespAbort {
            reason: reason.unwrap_or_else(|| "the handler failed after the head".to_owned()),
        },
        id,
    )
}

/// `DONE`: the stream's slot is released. `outcome` is `0` completed, `1`
/// aborted, `2` errored, `3` bailed.
///
/// # Errors
///
/// An outcome outside `0..=3`.
#[napi]
pub fn encode_done(id: u32, outcome: u32) -> napi::Result<Buffer> {
    encode(
        &Frame::Done {
            outcome: codec::done_outcome(outcome).map_err(fail)?,
        },
        id,
    )
}

/// `WINDOW`: `bytes` of request body the view has consumed, so the scheduler may
/// send that much more on stream `id`.
///
/// # Errors
///
/// Never in practice.
#[napi]
pub fn encode_window(id: u32, bytes: u32) -> napi::Result<Buffer> {
    encode(&Frame::Window { bytes }, id)
}

/// `WS_ACCEPT`: the upgrade is accepted. `subprotocol` is empty for none, and
/// `headers` is the `101`'s own list, without `Upgrade`, `Connection` or
/// `Sec-WebSocket-*`.
///
/// # Errors
///
/// An odd header list, or a header `http` writes itself.
#[napi]
pub fn encode_ws_accept(
    id: u32,
    subprotocol: String,
    headers: Vec<String>,
) -> napi::Result<Buffer> {
    encode(&codec::ws_accept(&subprotocol, &headers).map_err(fail)?, id)
}

/// `WS_SEND` carrying one message: text (valid UTF-8) or bytes.
///
/// # Errors
///
/// Text that is not valid UTF-8, or a message over the frame ceiling. Neither
/// message carries the bytes.
#[napi]
pub fn encode_ws_message(id: u32, binary: bool, data: Buffer) -> napi::Result<Buffer> {
    encode(&codec::ws_message(binary, &data).map_err(fail)?, id)
}

/// `WS_SEND` carrying a ping: its application data, at most 125 bytes.
///
/// # Errors
///
/// Data over 125 bytes, which a control frame cannot carry.
#[napi]
pub fn encode_ws_ping(id: u32, data: Buffer) -> napi::Result<Buffer> {
    encode(&codec::ws_ping(&data).map_err(fail)?, id)
}

/// `WS_SEND` carrying a close: a code the wire carries and its reason.
///
/// # Errors
///
/// A code outside the wire's set, or a reason over 123 bytes.
#[napi]
pub fn encode_ws_close(id: u32, code: u32, reason: String) -> napi::Result<Buffer> {
    encode(&codec::ws_close(code, &reason).map_err(fail)?, id)
}

/// One RFC 6455 frame for the socket `ws` reads. A client's frame is masked with
/// the four bytes of `mask`, as `ws` requires.
///
/// # Errors
///
/// An opcode that does not fit a byte, or a mask that is not four bytes.
#[napi]
pub fn ws_frame(opcode: u32, payload: Buffer, mask: Option<Buffer>) -> napi::Result<Buffer> {
    let opcode = u8::try_from(opcode).map_err(|_| fail("opcode does not fit u8"))?;
    let mask = match mask {
        Some(bytes) => {
            Some(<[u8; 4]>::try_from(bytes.as_ref()).map_err(|_| fail("a mask is four bytes"))?)
        }
        None => None,
    };
    Ok(Buffer::from(ws::encode_frame(opcode, &payload, mask)))
}

/// One frame `ws` wrote, as the bootstrap acts on it.
#[napi(object)]
pub struct OutEvent {
    /// `message`, `close`, `ping`, `pong` (dropped) or `refuse` (close, then stop).
    pub kind: String,
    /// Whether a `message` is binary.
    pub binary: Option<bool>,
    /// A `message`'s data.
    pub data: Option<Buffer>,
    /// A `close`'s code (absent when the frame had none), or a `refuse`'s code.
    pub code: Option<u32>,
    /// A `close`'s reason, or a `refuse`'s reason.
    pub reason: Option<String>,
}

impl OutEvent {
    fn bare(kind: &str) -> Self {
        Self {
            kind: kind.to_owned(),
            binary: None,
            data: None,
            code: None,
            reason: None,
        }
    }

    fn from_outbound(event: Outbound) -> Self {
        match event {
            Outbound::Message { binary, data } => Self {
                binary: Some(binary),
                data: Some(Buffer::from(data)),
                ..Self::bare("message")
            },
            Outbound::Close { code, reason } => Self {
                code: code.map(u32::from),
                reason: Some(reason),
                ..Self::bare("close")
            },
            Outbound::Ping(data) => Self {
                data: Some(Buffer::from(data)),
                ..Self::bare("ping")
            },
            Outbound::Pong => Self::bare("pong"),
            Outbound::Refuse { code, reason } => Self {
                code: Some(u32::from(code)),
                reason: Some(reason.to_owned()),
                ..Self::bare("refuse")
            },
        }
    }
}

/// The socket `ws` writes: bytes in, the frames it wrote out, one by one.
#[napi]
pub struct WsOutParser {
    parser: OutboundParser,
}

#[napi]
impl WsOutParser {
    /// A parser whose data frames carry at most `max_frame` bytes, the view's
    /// `BLASTIT_FRAME_MAX`.
    ///
    /// # Errors
    ///
    /// A limit the frame codec does not accept.
    #[napi(constructor)]
    pub fn new(max_frame: u32) -> napi::Result<Self> {
        Ok(Self {
            parser: OutboundParser::new(limits_of(max_frame)?),
        })
    }

    /// Appends bytes `ws` wrote.
    #[napi]
    pub fn feed(&mut self, data: Buffer) {
        self.parser.feed(data.as_ref());
    }

    /// Every complete frame buffered so far, in order. A refusal ends the list:
    /// nothing after it is read.
    ///
    /// # Errors
    ///
    /// A frame over the frame ceiling. The message names the lengths only.
    #[napi]
    pub fn drain(&mut self) -> napi::Result<Vec<OutEvent>> {
        let mut events = Vec::new();
        while let Some(event) = self.parser.next_event().map_err(fail)? {
            let refused = matches!(event, Outbound::Refuse { .. });
            events.push(OutEvent::from_outbound(event));
            if refused {
                break;
            }
        }
        Ok(events)
    }
}

fn encode(frame: &Frame, id: u32) -> napi::Result<Buffer> {
    codec::encode(frame, id).map(Buffer::from).map_err(fail)
}

fn fail(message: impl Into<String>) -> napi::Error {
    napi::Error::from_reason(message)
}
