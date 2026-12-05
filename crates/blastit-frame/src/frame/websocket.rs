//! The websocket messages of `view.chan`: `WS_RECV`, `WS_SEND` and the close
//! codes that `WS_SEND` and `WS_DISCONNECT` carry (ADR-0018 point 8, RFC 6455
//! §5.5 and §7.4).
//!
//! One websocket message is one frame. Its `data` is a `bytes32`, so it must
//! fit the channel's limit with its header, exactly like a body chunk. Text is
//! valid UTF-8 in both directions, and a close is its code followed by at most
//! [`WS_CLOSE_REASON_MAX`] bytes of reason. RFC 6455's own framing (masks,
//! fragments, opcodes, extensions) never reaches this codec: `http` owns it.

use crate::error::FrameError;
use crate::wire::{Reader, Sink, len_u32};

/// The `kind` of a text message, on `WS_RECV` and `WS_SEND`.
const KIND_TEXT: u8 = 0;
/// The `kind` of a binary message, on `WS_RECV` and `WS_SEND`.
const KIND_BYTES: u8 = 1;
/// The `kind` of a close, on `WS_SEND` only.
const KIND_CLOSE: u8 = 2;

/// The start of every handshake header: `http` writes these, never a view.
const HANDSHAKE_PREFIX: &[u8] = b"sec-websocket-";

/// The longest reason a close may carry, in bytes.
///
/// A control frame's payload is at most 125 bytes (RFC 6455 §5.5), and the
/// close code takes two of them.
pub const WS_CLOSE_REASON_MAX: usize = 123;

/// One websocket message: text, which is valid UTF-8 by construction, or bytes.
#[derive(Clone, PartialEq, Eq)]
pub enum WsMessage {
    /// A text message.
    Text(String),
    /// A binary message.
    Bytes(Vec<u8>),
}

/// What a view sends on a websocket: a message, or the close that ends it.
#[derive(Clone, PartialEq, Eq)]
pub enum WsOutput {
    /// A message for the client.
    Message(WsMessage),
    /// A close for the client.
    Close {
        /// A close code RFC 6455 §7.4 allows on the wire.
        code: u16,
        /// At most [`WS_CLOSE_REASON_MAX`] bytes of UTF-8.
        reason: String,
    },
}

/// Whether `code` may appear on the wire in a close or a disconnect (RFC 6455
/// §7.4).
///
/// `1005`, `1006` and `1015` are reserved for local use and never sent. `1004`,
/// `0..=999`, `1016..=2999` and `5000` upwards are not defined. `1012..=1014`
/// are the registered service codes; `1013` is the close a debt cap sends.
pub const fn is_wire_close_code(code: u16) -> bool {
    matches!(code, 1000..=1003 | 1007..=1014 | 3000..=4999)
}

/// Refuse a close code the wire does not carry.
pub(crate) fn check_close_code(code: u16) -> Result<(), FrameError> {
    if is_wire_close_code(code) {
        Ok(())
    } else {
        Err(FrameError::OutOfRange {
            field: "close code",
            detail: "not a close code RFC 6455 section 7.4 puts on the wire",
        })
    }
}

/// The message framing headers of an HTTP response, which `http` writes for the
/// `101` itself, or which a `101` must not carry (RFC 9110 §6.4, RFC 9112 §6).
const FRAMING_HEADERS: &[&[u8]] = &[
    b"content-length",
    b"transfer-encoding",
    b"trailer",
    b"keep-alive",
    b"te",
    b"proxy-connection",
];

/// Refuse a `WS_ACCEPT` header that is `http`'s to write.
///
/// `http` writes the `101` itself, with its `Upgrade` and `Connection` headers,
/// every `Sec-WebSocket-*` header that carries the handshake, and no message
/// framing (`Content-Length`, `Transfer-Encoding`, `Trailer`, `Keep-Alive`, `TE`,
/// `Proxy-Connection`). A view that sends one of those is refused rather than
/// believed.
pub(crate) fn check_accept_headers(headers: &[(Vec<u8>, Vec<u8>)]) -> Result<(), FrameError> {
    if headers.iter().any(|(name, _)| is_handshake_header(name)) {
        return Err(FrameError::OutOfRange {
            field: "headers",
            detail: "Upgrade, Connection, Sec-WebSocket-* and framing headers belong to http",
        });
    }
    Ok(())
}

fn is_handshake_header(name: &[u8]) -> bool {
    name.eq_ignore_ascii_case(b"upgrade")
        || name.eq_ignore_ascii_case(b"connection")
        || FRAMING_HEADERS
            .iter()
            .any(|framing| name.eq_ignore_ascii_case(framing))
        || name
            .get(..HANDSHAKE_PREFIX.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(HANDSHAKE_PREFIX))
}

/// Refuse a subprotocol name that carries a CR, an LF or a NUL.
///
/// A subprotocol is written into `Sec-WebSocket-Protocol`, where a line break
/// would start a new header. The scheduler also compares it byte for byte with
/// the list the client offered, so the codec refuses these bytes on both sides
/// rather than trust either end to have checked.
pub(crate) fn check_subprotocol(subprotocol: &str) -> Result<(), FrameError> {
    if subprotocol
        .bytes()
        .any(|byte| matches!(byte, b'\r' | b'\n' | 0))
    {
        return Err(FrameError::OutOfRange {
            field: "subprotocol",
            detail: "contains CR, LF or NUL",
        });
    }
    Ok(())
}

/// Write one `WS_RECV`, or the message part of a `WS_SEND`: `kind`, `data`.
pub(crate) fn write_message(sink: &mut impl Sink, message: &WsMessage) -> Result<(), FrameError> {
    let (kind, data) = match message {
        WsMessage::Text(text) => (KIND_TEXT, text.as_bytes()),
        WsMessage::Bytes(bytes) => (KIND_BYTES, bytes.as_slice()),
    };
    sink.put_u8(kind);
    sink.put_bytes32(data, "data")
}

/// Write one `WS_SEND`: a message, or a close whose `data` is its code and reason.
pub(crate) fn write_send(sink: &mut impl Sink, output: &WsOutput) -> Result<(), FrameError> {
    match output {
        WsOutput::Message(message) => write_message(sink, message),
        WsOutput::Close { code, reason } => {
            check_close_code(*code)?;
            check_reason_len(reason.as_bytes())?;
            sink.put_u8(KIND_CLOSE);
            sink.put_u32(len_u32(2 + reason.len(), "data")?);
            sink.put_u16(*code);
            sink.put_raw(reason.as_bytes());
            Ok(())
        }
    }
}

/// Read one `WS_RECV`: a text or a binary message, never a close.
pub(crate) fn read_recv(reader: &mut Reader<'_>) -> Result<WsMessage, FrameError> {
    let (kind, data) = read_kind_and_data(reader)?;
    read_message(kind, data)
}

/// Read one `WS_SEND`: a message, or a close.
pub(crate) fn read_send(reader: &mut Reader<'_>) -> Result<WsOutput, FrameError> {
    let (kind, data) = read_kind_and_data(reader)?;
    match kind {
        KIND_CLOSE => read_close(data),
        _ => read_message(kind, data).map(WsOutput::Message),
    }
}

fn read_kind_and_data<'a>(reader: &mut Reader<'a>) -> Result<(u8, &'a [u8]), FrameError> {
    let kind = reader.u8("kind")?;
    let data = reader.bytes32("data")?;
    Ok((kind, data))
}

fn read_message(kind: u8, data: &[u8]) -> Result<WsMessage, FrameError> {
    match kind {
        KIND_TEXT => Ok(WsMessage::Text(text_of(data, "data")?)),
        KIND_BYTES => Ok(WsMessage::Bytes(data.to_vec())),
        other => Err(FrameError::BadEnum {
            field: "kind",
            value: u64::from(other),
        }),
    }
}

/// A close's `data`: its `u16` code, then the reason.
fn read_close(data: &[u8]) -> Result<WsOutput, FrameError> {
    let Some((code, reason)) = data.split_first_chunk::<2>() else {
        return Err(FrameError::Truncated {
            field: "close code",
        });
    };
    let code = u16::from_le_bytes(*code);
    check_close_code(code)?;
    check_reason_len(reason)?;
    let reason = text_of(reason, "close reason")?;
    Ok(WsOutput::Close { code, reason })
}

fn check_reason_len(reason: &[u8]) -> Result<(), FrameError> {
    if reason.len() > WS_CLOSE_REASON_MAX {
        return Err(FrameError::OutOfRange {
            field: "close reason",
            detail: "longer than 123 bytes",
        });
    }
    Ok(())
}

fn text_of(bytes: &[u8], field: &'static str) -> Result<String, FrameError> {
    core::str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|_| FrameError::NotUtf8 { field })
}
