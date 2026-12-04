//! SPIKE (ADR-0018 S0), not shipped.
//!
//! The frame codes ADR-0018 adds and `blastit-frame` does not define yet: `COST`
//! (`0x0D`, `cpu_ns u64`) and the websocket family `WS_CONNECT` (`0x0E`),
//! `WS_ACCEPT` (`0x0F`), `WS_RECV` (`0x10`), `WS_SEND` (`0x11`) and
//! `WS_DISCONNECT` (`0x12`). They share the header `u32 length | u8 type | u32 id`
//! (little-endian, `length` counts the type byte onward) and the field rules of
//! `blastit-frame`. This module is local to the spike so the canonical codec is
//! not touched; it is what the S3 slice would move into `blastit-frame`.

use blastit_frame::{Frame, Limits, ReqHead, RespHead, Scheme};

/// `COST`: the CPU a flow spent since its previous send, in nanoseconds.
pub const COST: u8 = 0x0D;
/// `WS_CONNECT`: a websocket upgrade reached the view (`REQ_HEAD` fields plus subprotocols).
pub const WS_CONNECT: u8 = 0x0E;
/// `WS_ACCEPT`: the view accepted the upgrade.
pub const WS_ACCEPT: u8 = 0x0F;
/// `WS_RECV`: one client message for the view.
pub const WS_RECV: u8 = 0x10;
/// `WS_SEND`: one message the view wants to send.
pub const WS_SEND: u8 = 0x11;
/// `WS_DISCONNECT`: the client's close, or a cancel, for the view.
pub const WS_DISCONNECT: u8 = 0x12;

/// A header list: name and value as bytes, in arrival order.
pub type Headers = Vec<(Vec<u8>, Vec<u8>)>;

/// A text message.
pub const KIND_TEXT: u8 = 0;
/// A binary message.
pub const KIND_BYTES: u8 = 1;
/// A close: `data` is a `u16` code followed by the reason.
pub const KIND_CLOSE: u8 = 2;

/// Whether `ty` is one of the spike-only codes.
pub const fn is_spike(ty: u8) -> bool {
    matches!(
        ty,
        COST | WS_CONNECT | WS_ACCEPT | WS_RECV | WS_SEND | WS_DISCONNECT
    )
}

/// One spike-only frame, with its fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Spike {
    /// `COST`.
    Cost {
        /// CPU nanoseconds since the flow's previous send.
        cpu_ns: u64,
    },
    /// `WS_CONNECT`: the upgrade request and the subprotocols offered.
    WsConnect {
        /// The request head, as `REQ_HEAD` carries it.
        head: ReqHead,
        /// Subprotocols the client offered.
        subprotocols: Vec<String>,
    },
    /// `WS_ACCEPT`: the subprotocol chosen and the response headers.
    WsAccept {
        /// Empty, or one that was offered.
        subprotocol: String,
        /// Response headers, without `Sec-WebSocket-*`.
        headers: Vec<(Vec<u8>, Vec<u8>)>,
    },
    /// `WS_RECV`: one client message.
    WsRecv {
        /// [`KIND_TEXT`] or [`KIND_BYTES`].
        kind: u8,
        /// The message bytes.
        data: Vec<u8>,
    },
    /// `WS_SEND`: one message the view sends.
    WsSend {
        /// [`KIND_TEXT`], [`KIND_BYTES`] or [`KIND_CLOSE`].
        kind: u8,
        /// The message bytes (for a close, `u16` code then reason).
        data: Vec<u8>,
    },
    /// `WS_DISCONNECT`: the close code.
    WsDisconnect {
        /// RFC 6455 close code.
        code: u16,
    },
}

/// Appends `spike` as one frame on stream `id`.
///
/// # Errors
///
/// A field that does not fit its wire encoding, or a payload over the spike
/// ceiling of 1 MiB.
pub fn encode(spike: &Spike, id: u32, out: &mut Vec<u8>) -> Result<(), String> {
    let mut payload = Vec::new();
    let ty = match spike {
        Spike::Cost { cpu_ns } => {
            payload.extend_from_slice(&cpu_ns.to_le_bytes());
            COST
        }
        Spike::WsConnect { head, subprotocols } => {
            put_head(&mut payload, head)?;
            put_count(&mut payload, subprotocols.len())?;
            for protocol in subprotocols {
                put_bytes32(&mut payload, protocol.as_bytes())?;
            }
            WS_CONNECT
        }
        Spike::WsAccept {
            subprotocol,
            headers,
        } => {
            put_bytes32(&mut payload, subprotocol.as_bytes())?;
            put_headers(&mut payload, headers)?;
            WS_ACCEPT
        }
        Spike::WsRecv { kind, data } => {
            payload.push(*kind);
            put_bytes32(&mut payload, data)?;
            WS_RECV
        }
        Spike::WsSend { kind, data } => {
            payload.push(*kind);
            put_bytes32(&mut payload, data)?;
            WS_SEND
        }
        Spike::WsDisconnect { code } => {
            payload.extend_from_slice(&code.to_le_bytes());
            WS_DISCONNECT
        }
    };
    put_header(out, ty, id, &payload)
}

/// Decodes the payload of a spike-only frame of type `ty`.
///
/// # Errors
///
/// A type that is not a spike code, a truncated or over-long payload, or a
/// string that is not UTF-8. The message never includes the payload.
pub fn decode(ty: u8, payload: &[u8]) -> Result<Spike, String> {
    let mut reader = Reader { rest: payload };
    let spike = match ty {
        COST => Spike::Cost {
            cpu_ns: reader.u64()?,
        },
        WS_CONNECT => {
            let head = take_head(&mut reader)?;
            let count = reader.u16()?;
            let mut subprotocols = Vec::new();
            for _ in 0..count {
                subprotocols.push(reader.string32()?);
            }
            Spike::WsConnect { head, subprotocols }
        }
        WS_ACCEPT => Spike::WsAccept {
            subprotocol: reader.string32()?,
            headers: take_headers(&mut reader)?,
        },
        WS_RECV => Spike::WsRecv {
            kind: reader.u8()?,
            data: reader.bytes32()?,
        },
        WS_SEND => Spike::WsSend {
            kind: reader.u8()?,
            data: reader.bytes32()?,
        },
        WS_DISCONNECT => Spike::WsDisconnect {
            code: reader.u16()?,
        },
        _ => return Err(format!("{ty:#04x} is not a spike-only frame")),
    };
    reader.finish()?;
    Ok(spike)
}

/// Encodes a `blastit-frame` head payload with `REQ_HEAD`'s field order.
fn put_head(out: &mut Vec<u8>, head: &ReqHead) -> Result<(), String> {
    put_bytes32(out, &head.method)?;
    put_bytes32(out, &head.target)?;
    put_headers(out, &head.headers)?;
    put_bytes32(out, head.remote_addr.as_bytes())?;
    out.push(head.scheme.code());
    put_bytes32(out, head.server_name.as_bytes())?;
    out.extend_from_slice(&head.server_port.to_le_bytes());
    put_bytes32(out, head.peer_addr.as_bytes())
}

fn take_head(reader: &mut Reader<'_>) -> Result<ReqHead, String> {
    let method = reader.bytes32()?;
    let target = reader.bytes32()?;
    let headers = take_headers(reader)?;
    let remote_addr = reader.string32()?;
    let scheme = Scheme::from_code(reader.u8()?).map_err(|err| err.to_string())?;
    let server_name = reader.string32()?;
    let server_port = reader.u16()?;
    let peer_addr = reader.string32()?;
    Ok(ReqHead {
        method,
        target,
        headers,
        remote_addr,
        scheme,
        server_name,
        server_port,
        peer_addr,
    })
}

fn put_headers(out: &mut Vec<u8>, headers: &[(Vec<u8>, Vec<u8>)]) -> Result<(), String> {
    put_count(out, headers.len())?;
    for (name, value) in headers {
        put_bytes32(out, name)?;
        put_bytes32(out, value)?;
    }
    Ok(())
}

fn take_headers(reader: &mut Reader<'_>) -> Result<Headers, String> {
    let count = reader.u16()?;
    let mut headers = Vec::new();
    for _ in 0..count {
        headers.push((reader.bytes32()?, reader.bytes32()?));
    }
    Ok(headers)
}

fn put_count(out: &mut Vec<u8>, count: usize) -> Result<(), String> {
    let count = u16::try_from(count).map_err(|_| "a count does not fit u16".to_owned())?;
    out.extend_from_slice(&count.to_le_bytes());
    Ok(())
}

fn put_bytes32(out: &mut Vec<u8>, bytes: &[u8]) -> Result<(), String> {
    let len = u32::try_from(bytes.len()).map_err(|_| "a field does not fit u32".to_owned())?;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(bytes);
    Ok(())
}

fn put_header(out: &mut Vec<u8>, ty: u8, id: u32, payload: &[u8]) -> Result<(), String> {
    let length = u32::try_from(payload.len() + 5).map_err(|_| "frame too large".to_owned())?;
    if payload.len() > 1024 * 1024 {
        return Err("a spike frame is capped at 1 MiB".to_owned());
    }
    out.extend_from_slice(&length.to_le_bytes());
    out.push(ty);
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(payload);
    Ok(())
}

/// Encodes a standard `blastit-frame` frame with the default limits.
///
/// # Errors
///
/// [`blastit_frame::FrameError`] rendered as text, for a frame the limits refuse.
pub fn encode_std(frame: &Frame, id: u32, out: &mut Vec<u8>) -> Result<(), String> {
    Limits::default()
        .encode(frame, id, out)
        .map_err(|err| err.to_string())
}

/// A `RESP_HEAD` for `status` with flat `name, value, …` headers.
pub fn resp_head(status: u16, reason: &str, headers: &[(Vec<u8>, Vec<u8>)]) -> Frame {
    Frame::RespHead(RespHead {
        status,
        reason: reason.as_bytes().to_vec(),
        headers: headers.to_vec(),
    })
}

struct Reader<'a> {
    rest: &'a [u8],
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], String> {
        if self.rest.len() < n {
            return Err("a spike frame is truncated".to_owned());
        }
        let (head, tail) = self.rest.split_at(n);
        self.rest = tail;
        Ok(head)
    }

    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, String> {
        let bytes = self.take(2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn u32(&mut self) -> Result<u32, String> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn u64(&mut self) -> Result<u64, String> {
        let bytes = self.take(8)?;
        let mut array = [0_u8; 8];
        array.copy_from_slice(bytes);
        Ok(u64::from_le_bytes(array))
    }

    fn bytes32(&mut self) -> Result<Vec<u8>, String> {
        let len = usize::try_from(self.u32()?).map_err(|_| "a length does not fit".to_owned())?;
        Ok(self.take(len)?.to_vec())
    }

    fn string32(&mut self) -> Result<String, String> {
        String::from_utf8(self.bytes32()?).map_err(|_| "a string32 field is not UTF-8".to_owned())
    }

    fn finish(&self) -> Result<(), String> {
        if self.rest.is_empty() {
            Ok(())
        } else {
            Err("a spike frame has trailing bytes".to_owned())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Spike, decode, encode};
    use blastit_frame::{ReqHead, Scheme};

    #[test]
    fn spike_frames_round_trip_through_their_own_header() {
        let head = ReqHead {
            method: b"GET".to_vec(),
            target: b"/ws?x=1".to_vec(),
            headers: vec![(b"Upgrade".to_vec(), b"websocket".to_vec())],
            remote_addr: "203.0.113.7".to_owned(),
            scheme: Scheme::Http,
            server_name: "localhost".to_owned(),
            server_port: 8080,
            peer_addr: "127.0.0.1:50000".to_owned(),
        };
        let frames = [
            Spike::Cost { cpu_ns: 42 },
            Spike::WsConnect {
                head,
                subprotocols: vec!["chat".to_owned()],
            },
            Spike::WsSend {
                kind: 2,
                data: vec![3, 232, b'b', b'y', b'e'],
            },
            Spike::WsDisconnect { code: 1000 },
        ];
        for frame in frames {
            let mut bytes = Vec::new();
            assert!(encode(&frame, 7, &mut bytes).is_ok());
            // The header: u32 length (type + id + payload), u8 type, u32 id.
            let ty = bytes[4];
            let id = u32::from_le_bytes([bytes[5], bytes[6], bytes[7], bytes[8]]);
            assert_eq!(id, 7);
            assert_eq!(decode(ty, &bytes[9..]).as_ref(), Ok(&frame));
        }
    }

    #[test]
    fn a_truncated_or_padded_spike_payload_is_refused() {
        assert!(decode(super::WS_RECV, &[0]).is_err());
        assert!(decode(super::WS_DISCONNECT, &[0xe8, 0x03, 0x00]).is_err());
        assert!(decode(super::COST, &[0; 9]).is_err());
    }
}
