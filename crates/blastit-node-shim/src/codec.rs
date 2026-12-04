//! The sans-IO `view.chan` codec the Node bootstrap drives (ADR-0018 point 2).
//! SPIKE (ADR-0018 S0), not shipped.
//!
//! [`Codec`] owns a `blastit-frame` [`Decoder`] and nothing else: the bootstrap
//! `feed`s it the bytes `net.Socket({ fd })` read, and `drain`s the inbound
//! frames as plain objects. The encoders are free functions that return the
//! bytes to write, so libuv does all the I/O and this crate never touches a
//! descriptor.

use blastit_frame::{Decoder, DoneOutcome, Frame, Limits, RawFrame, RespHead, Scheme, TypeCode};
use napi::bindgen_prelude::{BigInt, Buffer};
use napi_derive::napi;

use crate::spike_wire::{self, Headers, Spike};

/// One decoded inbound frame, as the bootstrap reads it. `kind` is the wire
/// name; the other fields are set for the kinds that carry them.
#[napi(object)]
pub struct InFrame {
    /// The frame's wire name, such as `REQ_HEAD`.
    pub kind: String,
    /// The stream the frame belongs to.
    pub id: u32,
    /// Request method (`REQ_HEAD`, `WS_CONNECT`).
    pub method: Option<String>,
    /// Request target, query included (`REQ_HEAD`, `WS_CONNECT`).
    pub target: Option<String>,
    /// Headers as a flat `name, value, name, value, …` list.
    pub headers: Option<Vec<String>>,
    /// The client address the front end resolved.
    pub remote_addr: Option<String>,
    /// `http` or `https`.
    pub scheme: Option<String>,
    /// The `Host` value.
    pub server_name: Option<String>,
    /// The `Host` port.
    pub server_port: Option<u32>,
    /// The address of the socket the request arrived on.
    pub peer_addr: Option<String>,
    /// Subprotocols offered (`WS_CONNECT`).
    pub subprotocols: Option<Vec<String>>,
    /// A body chunk (`REQ_BODY`, `WS_RECV`).
    pub body: Option<Buffer>,
    /// Credit granted (`WINDOW`).
    pub bytes: Option<u32>,
    /// `0` text, `1` binary (`WS_RECV`).
    pub ws_kind: Option<u32>,
    /// The close code (`WS_DISCONNECT`).
    pub code: Option<u32>,
}

impl InFrame {
    fn blank(kind: &str, id: u32) -> Self {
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
            bytes: None,
            ws_kind: None,
            code: None,
        }
    }

    fn from_head(kind: &str, id: u32, head: blastit_frame::ReqHead) -> Self {
        let headers = head
            .headers
            .iter()
            .flat_map(|(name, value)| {
                [
                    String::from_utf8_lossy(name).into_owned(),
                    String::from_utf8_lossy(value).into_owned(),
                ]
            })
            .collect();
        Self {
            method: Some(String::from_utf8_lossy(&head.method).into_owned()),
            target: Some(String::from_utf8_lossy(&head.target).into_owned()),
            headers: Some(headers),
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
            ..Self::blank(kind, id)
        }
    }
}

/// The inbound half of `view.chan`: bytes in, frames out.
#[napi]
pub struct Codec {
    decoder: Decoder,
}

impl Default for Codec {
    fn default() -> Self {
        Self {
            decoder: Decoder::new(Limits::default()),
        }
    }
}

#[napi]
impl Codec {
    /// A codec with the default 1 MiB frame ceiling.
    #[napi(constructor)]
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends bytes read from the channel.
    #[napi]
    pub fn feed(&mut self, data: Buffer) {
        self.decoder.push(data.as_ref());
    }

    /// Every complete frame buffered so far, in arrival order.
    ///
    /// # Errors
    ///
    /// A strict decode failure. The codec is then poisoned, and the message
    /// names the error kind only, never a payload.
    #[napi]
    pub fn drain(&mut self) -> napi::Result<Vec<InFrame>> {
        let mut frames = Vec::new();
        loop {
            match self.decoder.next_raw() {
                Ok(Some((id, raw))) => frames.push(in_frame(id, raw).map_err(fail)?),
                Ok(None) => return Ok(frames),
                Err(err) => return Err(fail(err.to_string())),
            }
        }
    }
}

fn in_frame(id: u32, raw: RawFrame) -> Result<InFrame, String> {
    let ty = raw.ty;
    if spike_wire::is_spike(ty) {
        return match spike_wire::decode(ty, &raw.payload)? {
            Spike::WsConnect { head, subprotocols } => Ok(InFrame {
                subprotocols: Some(subprotocols),
                ..InFrame::from_head("WS_CONNECT", id, head)
            }),
            Spike::WsRecv { kind, data } => Ok(InFrame {
                ws_kind: Some(u32::from(kind)),
                body: Some(Buffer::from(data)),
                ..InFrame::blank("WS_RECV", id)
            }),
            Spike::WsDisconnect { code } => Ok(InFrame {
                code: Some(u32::from(code)),
                ..InFrame::blank("WS_DISCONNECT", id)
            }),
            _ => Err(format!("{ty:#04x} is not an inbound frame")),
        };
    }
    let kind = TypeCode::from_code(ty).map_or("UNKNOWN", TypeCode::name);
    match raw.into_frame().map_err(|err| err.to_string())? {
        Frame::ReqHead(head) => Ok(InFrame::from_head("REQ_HEAD", id, head)),
        Frame::ReqBody(body) => Ok(InFrame {
            body: Some(Buffer::from(body)),
            ..InFrame::blank("REQ_BODY", id)
        }),
        Frame::ReqEnd => Ok(InFrame::blank("REQ_END", id)),
        Frame::Cancel => Ok(InFrame::blank("CANCEL", id)),
        Frame::Window { bytes } => Ok(InFrame {
            bytes: Some(bytes),
            ..InFrame::blank("WINDOW", id)
        }),
        _ => Err(format!("{kind} is not an inbound frame")),
    }
}

/// `READY` (`view.chan`, id 0).
#[napi]
pub fn encode_ready() -> napi::Result<Buffer> {
    encode_std(&Frame::Ready, 0)
}

/// `RESP_HEAD`: the status, the reason and flat `name, value, …` headers.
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
    let status = u16::try_from(status).map_err(|_| fail("status does not fit u16"))?;
    let frame = Frame::RespHead(RespHead {
        status,
        reason: reason.into_bytes(),
        headers: pairs(headers)?,
    });
    encode_std(&frame, id)
}

/// `RESP_BODY`: one chunk of the response body.
///
/// # Errors
///
/// A chunk over the frame ceiling (the bootstrap sends at most 256 KiB).
#[napi]
pub fn encode_resp_body(id: u32, body: Buffer) -> napi::Result<Buffer> {
    encode_std(&Frame::RespBody(body.to_vec()), id)
}

/// `RESP_END`: the response is complete.
#[napi]
pub fn encode_resp_end(id: u32) -> napi::Result<Buffer> {
    encode_std(&Frame::RespEnd, id)
}

/// `DONE`: the worker slot is released. `outcome` is `0` completed, `1` aborted,
/// `2` errored, `3` bailed.
///
/// # Errors
///
/// An outcome outside `0..=3`.
#[napi]
pub fn encode_done(id: u32, outcome: u32) -> napi::Result<Buffer> {
    let code = u8::try_from(outcome).map_err(|_| fail("outcome does not fit u8"))?;
    let outcome = DoneOutcome::from_code(code).map_err(|err| fail(err.to_string()))?;
    encode_std(&Frame::Done { outcome }, id)
}

/// `WINDOW`: `bytes` more body bytes the sender may send on stream `id`.
#[napi]
pub fn encode_window(id: u32, bytes: u32) -> napi::Result<Buffer> {
    encode_std(&Frame::Window { bytes }, id)
}

/// `COST` (ADR-0018 point 7): the CPU nanoseconds since the flow's last send.
///
/// # Errors
///
/// A value that does not fit `u64`.
#[napi]
pub fn encode_cost(id: u32, cpu_ns: BigInt) -> napi::Result<Buffer> {
    let (negative, value, lossless) = cpu_ns.get_u64();
    if negative || !lossless {
        return Err(fail("COST does not fit u64"));
    }
    encode_spike(&Spike::Cost { cpu_ns: value }, id)
}

/// `WS_ACCEPT`: the subprotocol chosen (empty for none) and the headers.
///
/// # Errors
///
/// An odd header list or a field too large.
#[napi]
pub fn encode_ws_accept(
    id: u32,
    subprotocol: String,
    headers: Vec<String>,
) -> napi::Result<Buffer> {
    encode_spike(
        &Spike::WsAccept {
            subprotocol,
            headers: pairs(headers)?,
        },
        id,
    )
}

/// `WS_SEND`: one message to the client. `kind` is `0` text, `1` binary, `2`
/// close (`data` is then the `u16` code followed by the reason).
///
/// # Errors
///
/// An unknown kind.
#[napi]
pub fn encode_ws_send(id: u32, kind: u32, data: Buffer) -> napi::Result<Buffer> {
    let kind = u8::try_from(kind).map_err(|_| fail("kind does not fit u8"))?;
    if kind > spike_wire::KIND_CLOSE {
        return Err(fail("kind is not text, bytes or close"));
    }
    encode_spike(
        &Spike::WsSend {
            kind,
            data: data.to_vec(),
        },
        id,
    )
}

/// One RFC 6455 frame the view read from `ws`'s server-side writes.
#[napi(object)]
pub struct WsFrameObj {
    /// Bytes of the input this frame used.
    pub consumed: u32,
    /// The FIN bit.
    pub fin: bool,
    /// The opcode (`1` text, `2` binary, `8` close, `9` ping, `10` pong).
    pub opcode: u32,
    /// The unmasked payload.
    pub payload: Buffer,
}

/// `wsParse(buf)`: the first complete RFC 6455 frame in `buf`, or `null` while
/// it is incomplete.
///
/// # Errors
///
/// A frame the spike does not accept (reserved bits, a fragmented control
/// frame, a payload over the ceiling).
#[napi(js_name = "wsParse")]
pub fn ws_parse(buf: Buffer) -> napi::Result<Option<WsFrameObj>> {
    let parsed = crate::ws::parse(buf.as_ref()).map_err(fail)?;
    Ok(parsed.map(|(consumed, frame)| WsFrameObj {
        consumed: u32::try_from(consumed).unwrap_or(u32::MAX),
        fin: frame.fin,
        opcode: u32::from(frame.opcode),
        payload: Buffer::from(frame.payload),
    }))
}

/// `wsEncode(opcode, payload, mask?)`: one final RFC 6455 frame. A 4-byte `mask`
/// makes it a client frame.
///
/// # Errors
///
/// An opcode outside `0..=15`, or a mask that is not 4 bytes.
#[napi(js_name = "wsEncode")]
pub fn ws_encode(opcode: u32, payload: Buffer, mask: Option<Buffer>) -> napi::Result<Buffer> {
    let opcode = u8::try_from(opcode).map_err(|_| fail("opcode does not fit u8"))?;
    if opcode > 0x0f {
        return Err(fail("opcode is outside the 4-bit field"));
    }
    let mask = match mask {
        None => None,
        Some(bytes) => match bytes.as_ref() {
            [a, b, c, d] => Some([*a, *b, *c, *d]),
            _ => return Err(fail("a websocket mask is 4 bytes")),
        },
    };
    Ok(Buffer::from(crate::ws::encode(
        opcode,
        payload.as_ref(),
        mask,
    )))
}

fn pairs(flat: Vec<String>) -> napi::Result<Headers> {
    if flat.len() % 2 != 0 {
        return Err(fail("a header list is name, value pairs"));
    }
    let mut out = Vec::with_capacity(flat.len() / 2);
    let mut rest = flat.into_iter();
    while let (Some(name), Some(value)) = (rest.next(), rest.next()) {
        out.push((name.into_bytes(), value.into_bytes()));
    }
    Ok(out)
}

fn encode_std(frame: &Frame, id: u32) -> napi::Result<Buffer> {
    let mut out = Vec::new();
    spike_wire::encode_std(frame, id, &mut out).map_err(fail)?;
    Ok(Buffer::from(out))
}

fn encode_spike(spike: &Spike, id: u32) -> napi::Result<Buffer> {
    let mut out = Vec::new();
    spike_wire::encode(spike, id, &mut out).map_err(fail)?;
    Ok(Buffer::from(out))
}

fn fail(message: impl Into<String>) -> napi::Error {
    napi::Error::from_reason(message)
}
