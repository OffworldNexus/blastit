//! The sans-IO `view.chan` codec the Node bootstrap drives (ADR-0018 point 2).
//!
//! [`Channel`] owns a `blastit-frame` [`Decoder`] and nothing else. The encoders
//! are free functions that return the bytes to write, so libuv does all the I/O
//! and this crate never touches a descriptor.

use blastit_frame::{Decoder, DoneOutcome, Frame, Limits, RespHead, WsMessage, WsOutput};
use blastit_ws::CONTROL_PAYLOAD_MAX;

/// Whether `frame` is one the scheduler sends to a view. Anything else on the
/// inbound half of `view.chan` is a protocol error.
#[must_use]
pub const fn is_inbound(frame: &Frame) -> bool {
    matches!(
        frame,
        Frame::ReqHead(_)
            | Frame::ReqBody(_)
            | Frame::ReqEnd
            | Frame::Cancel
            | Frame::Window { .. }
            | Frame::WsConnect { .. }
            | Frame::WsRecv(_)
            | Frame::WsPong(_)
            | Frame::WsDisconnect { .. }
    )
}

/// The inbound half of `view.chan`: bytes in, scheduler frames out.
pub struct Channel {
    decoder: Decoder,
}

impl Default for Channel {
    fn default() -> Self {
        Self::new()
    }
}

impl Channel {
    /// A channel with the default 1 MiB frame ceiling.
    #[must_use]
    pub fn new() -> Self {
        Self::with_limits(Limits::default())
    }

    /// A channel whose frames are limited by `limits`: the view's `BLASTIT_FRAME_MAX`,
    /// as the spawn passes it.
    #[must_use]
    pub fn with_limits(limits: Limits) -> Self {
        Self {
            decoder: Decoder::new(limits),
        }
    }

    /// Appends bytes read from the channel.
    pub fn feed(&mut self, bytes: &[u8]) {
        self.decoder.push(bytes);
    }

    /// The next complete inbound frame, with its stream id, or `None` while the
    /// frame is still incomplete.
    ///
    /// # Errors
    ///
    /// A strict decode failure, or a frame only a view sends. The message names
    /// the failure and never a payload, so it is safe in a view's stderr.
    pub fn next_inbound(&mut self) -> Result<Option<(u32, Frame)>, String> {
        match self.decoder.next_frame() {
            Ok(None) => Ok(None),
            Ok(Some((id, frame))) if is_inbound(&frame) => Ok(Some((id, frame))),
            Ok(Some(_)) => Err("a frame the scheduler never sends to a view".to_owned()),
            Err(err) => Err(err.to_string()),
        }
    }
}

/// Encodes one frame on stream `id` with the default limits.
///
/// # Errors
///
/// A field that does not fit its wire encoding, or a frame over the ceiling.
pub fn encode(frame: &Frame, id: u32) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    Limits::default()
        .encode(frame, id, &mut out)
        .map_err(|err| err.to_string())?;
    Ok(out)
}

/// `RESP_HEAD` from a status, a reason and a flat `name, value, …` header list.
///
/// # Errors
///
/// A status outside `100..=999`, an odd header list, or a field too large.
pub fn resp_head(status: u32, reason: &str, flat: &[String]) -> Result<Frame, String> {
    let status = u16::try_from(status).map_err(|_| "status does not fit u16".to_owned())?;
    Ok(Frame::RespHead(RespHead {
        status,
        reason: reason.as_bytes().to_vec(),
        headers: pairs(flat)?,
    }))
}

/// `DONE`'s outcome: `0` completed, `1` aborted, `2` errored, `3` bailed.
///
/// # Errors
///
/// An outcome outside `0..=3`.
pub fn done_outcome(code: u32) -> Result<DoneOutcome, String> {
    let code = u8::try_from(code).map_err(|_| "outcome does not fit u8".to_owned())?;
    DoneOutcome::from_code(code).map_err(|err| err.to_string())
}

/// `WS_ACCEPT`: the subprotocol the view chose (empty for none) and the headers of
/// its `101`, as a flat `name, value, …` list. `http` writes the handshake itself.
///
/// # Errors
///
/// An odd header list. The canonical codec refuses `Sec-WebSocket-*` headers when
/// the frame is encoded.
pub fn ws_accept(subprotocol: &str, flat: &[String]) -> Result<Frame, String> {
    Ok(Frame::WsAccept {
        subprotocol: subprotocol.to_owned(),
        headers: pairs(flat)?,
    })
}

/// `WS_SEND` carrying one message: text, which must be valid UTF-8, or bytes.
///
/// # Errors
///
/// Text that is not valid UTF-8. The message names the rule, not the bytes.
pub fn ws_message(binary: bool, data: &[u8]) -> Result<Frame, String> {
    let message = if binary {
        WsMessage::Bytes(data.to_vec())
    } else {
        WsMessage::Text(
            String::from_utf8(data.to_vec())
                .map_err(|_| "a text message is not valid UTF-8".to_owned())?,
        )
    };
    Ok(Frame::WsSend(WsOutput::Message(message)))
}

/// `WS_SEND` carrying a ping: its application data, at most 125 bytes, never
/// checked as UTF-8.
///
/// # Errors
///
/// Data over 125 bytes, which a control frame cannot carry.
pub fn ws_ping(data: &[u8]) -> Result<Frame, String> {
    if u64::try_from(data.len()).is_ok_and(|len| len > CONTROL_PAYLOAD_MAX) {
        return Err("a ping is at most 125 bytes".to_owned());
    }
    Ok(Frame::WsSend(WsOutput::Ping(data.to_vec())))
}

/// `WS_SEND` carrying a close: a code the wire carries and a reason of at most 123
/// bytes.
///
/// # Errors
///
/// A code outside the wire's set, or a code that does not fit `u16`.
pub fn ws_close(code: u32, reason: &str) -> Result<Frame, String> {
    let code = u16::try_from(code).map_err(|_| "close code does not fit u16".to_owned())?;
    Ok(Frame::WsSend(WsOutput::Close {
        code,
        reason: reason.to_owned(),
    }))
}

/// The largest integer a JavaScript `Number` holds exactly: `2^53 - 1`.
pub const MAX_EXACT: u64 = (1 << 53) - 1;

/// The whole number a JavaScript `Number` names, when it names one exactly.
///
/// # Errors
///
/// A value that is not finite, not whole, negative, or above [`MAX_EXACT`]. Such a
/// value cannot be a stream id or a CPU count, so it is refused, never rounded.
pub fn exact_integer(value: f64) -> Result<u64, String> {
    if !value.is_finite() || value.trunc() != value || value < 0.0 || value > MAX_EXACT as f64 {
        return Err("a count must be a whole number from 0 to 2^53 - 1".to_owned());
    }
    Ok(value as u64)
}

/// The `Number` a count is handed to JavaScript as, exactly.
///
/// # Errors
///
/// A count above [`MAX_EXACT`], which a `Number` would round.
pub fn exact_number(count: u64) -> Result<f64, String> {
    if count > MAX_EXACT {
        return Err("the count is past 2^53 - 1 and a Number cannot hold it exactly".to_owned());
    }
    Ok(count as f64)
}

/// `COST` (`0x0D`): the thread CPU time, in nanoseconds, since the previous send on
/// the view's channel. The canonical frame, encoded by [`encode`].
#[must_use]
pub const fn cost(cpu_ns: u64) -> Frame {
    Frame::Cost { cpu_ns }
}

/// The flat `name, value, …` list as byte pairs, in arrival order.
///
/// # Errors
///
/// An odd number of strings: a name without its value.
pub fn pairs(flat: &[String]) -> Result<Vec<(Vec<u8>, Vec<u8>)>, String> {
    if flat.len() % 2 != 0 {
        return Err("a header list is name, value pairs".to_owned());
    }
    Ok(flat
        .chunks_exact(2)
        .map(|pair| (pair[0].clone().into_bytes(), pair[1].clone().into_bytes()))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::{
        Channel, done_outcome, encode, is_inbound, pairs, resp_head, ws_accept, ws_close,
        ws_message, ws_ping,
    };
    use blastit_frame::{Frame, ReqHead, Scheme};

    fn head() -> ReqHead {
        ReqHead {
            method: b"POST".to_vec(),
            target: b"/echo?x=1".to_vec(),
            headers: vec![(b"Host".to_vec(), b"app.example".to_vec())],
            remote_addr: "203.0.113.7".to_owned(),
            scheme: Scheme::Https,
            server_name: "app.example".to_owned(),
            server_port: 443,
            peer_addr: "127.0.0.1:50000".to_owned(),
        }
    }

    #[test]
    fn scheduler_frames_decode_and_bytes_arrive_in_any_chunking() {
        let mut wire = encode(&Frame::ReqHead(head()), 7).unwrap_or_default();
        wire.extend(encode(&Frame::ReqBody(b"abc".to_vec()), 7).unwrap_or_default());
        wire.extend(encode(&Frame::Window { bytes: 9 }, 7).unwrap_or_default());
        let mut channel = Channel::new();
        let mut seen = Vec::new();
        for byte in &wire {
            channel.feed(&[*byte]);
            while let Ok(Some(frame)) = channel.next_inbound() {
                seen.push(frame);
            }
        }
        assert_eq!(seen.len(), 3);
        assert_eq!(seen[0].0, 7);
        assert!(matches!(&seen[0].1, Frame::ReqHead(h) if h.target == b"/echo?x=1"));
        assert!(matches!(&seen[1].1, Frame::ReqBody(body) if body == b"abc"));
        assert!(matches!(seen[2].1, Frame::Window { bytes: 9 }));
    }

    #[test]
    fn a_frame_only_a_view_sends_is_a_protocol_error_that_names_no_payload() {
        let wire = encode(&Frame::RespBody(b"secret-body".to_vec()), 3).unwrap_or_default();
        let mut channel = Channel::new();
        channel.feed(&wire);
        let err = channel.next_inbound().err().unwrap_or_default();
        assert!(err.contains("never sends"), "{err}");
        assert!(!err.contains("secret"), "{err}");
    }

    #[test]
    fn the_view_frames_encode_with_the_canonical_codec() {
        let frame = resp_head(201, "Created", &["x-a".to_owned(), "1".to_owned()]);
        assert!(
            frame
                .as_ref()
                .is_ok_and(|f| matches!(f, Frame::RespHead(r) if r.status == 201))
        );
        let abort = Frame::RespAbort {
            reason: "handler failed".to_owned(),
        };
        assert!(encode(&abort, 1).is_ok_and(|bytes| !bytes.is_empty()));
        assert!(encode(&Frame::Ready, 0).is_ok());
    }

    #[test]
    fn websocket_frames_refuse_what_the_canonical_codec_refuses() {
        let handshake = ws_accept("", &["Sec-WebSocket-Accept".to_owned(), "x".to_owned()]);
        assert!(handshake.is_ok_and(|f| encode(&f, 4).is_err()));
        let accept = ws_accept("chat", &["x-app".to_owned(), "1".to_owned()]);
        assert!(accept.is_ok_and(|f| encode(&f, 4).is_ok()));
        assert!(ws_message(false, &[0xFF]).is_err());
        assert!(ws_message(true, &[0xFF]).is_ok_and(|f| encode(&f, 4).is_ok()));
        assert!(ws_close(1005, "").is_ok_and(|f| encode(&f, 4).is_err()));
        assert!(ws_close(1001, "bye").is_ok_and(|f| encode(&f, 4).is_ok()));
        assert!(ws_close(70_000, "").is_err());
        assert!(ws_ping(&[7; 125]).is_ok_and(|f| encode(&f, 4).is_ok()));
        assert!(ws_ping(&[7; 126]).is_err());
    }

    #[test]
    fn websocket_frames_from_the_scheduler_are_inbound() {
        let wire = encode(&Frame::WsDisconnect { code: 1001 }, 9).unwrap_or_default();
        let mut channel = Channel::new();
        channel.feed(&wire);
        assert!(matches!(
            channel.next_inbound(),
            Ok(Some((9, Frame::WsDisconnect { code: 1001 })))
        ));
        // A pong is inbound: it is the answer to a ping the view sent.
        assert!(is_inbound(&Frame::WsPong(b"p".to_vec())));
    }

    #[test]
    fn outcomes_and_header_lists_are_checked() {
        assert!(done_outcome(0).is_ok());
        assert!(done_outcome(4).is_err());
        assert!(done_outcome(256).is_err());
        assert!(pairs(&["lonely".to_owned()]).is_err());
        assert!(resp_head(70_000, "", &[]).is_err());
        assert!(!is_inbound(&Frame::Ready));
    }
}
