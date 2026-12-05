//! The RFC 6455 framing the Node facade speaks on its socket (ADR-0018 point 8).
//!
//! `ws` and `@hono/node-ws` read and write real RFC 6455 frames, so the facade
//! re-frames: [`encode_frame`] builds the frames `ws` reads (a client's are
//! masked, as `ws` requires), and [`OutboundParser`] turns the frames `ws`
//! writes back into the messages `WS_SEND` carries. `http` terminates the same
//! framing for the client, and none of it reaches the scheduler: this module
//! owns only the view's side, and depends on no HTTP crate.
//!
//! The decision on control and continuation frames (the view never sends them):
//!
//! - **Pong** is dropped. An unsolicited pong is legal (RFC 6455 §5.5.3), and a
//!   client's pings and pongs are `http`'s, so nothing is lost on the wire.
//! - **Ping, continuation and a fragmented message** close the socket `1003`
//!   (unsupported data): the view never fragments and never pings.
//! - **Reserved opcodes, reserved bits, a masked server frame, an oversized
//!   control frame or a close code the wire does not carry** close it `1002`
//!   (protocol error). Text that is not UTF-8 closes it `1007`.
//!
//! A refusal stops the parser; the caller sends the close, and the scheduler's
//! `WS_DISCONNECT` finishes the stream as usual.

use blastit_frame::{Limits, is_wire_close_code};

/// A continuation frame (RFC 6455 §5.2): never sent by the view.
pub const OP_CONTINUATION: u8 = 0x0;
/// A text frame.
pub const OP_TEXT: u8 = 0x1;
/// A binary frame.
pub const OP_BINARY: u8 = 0x2;
/// A close frame.
pub const OP_CLOSE: u8 = 0x8;
/// A ping frame.
pub const OP_PING: u8 = 0x9;
/// A pong frame.
pub const OP_PONG: u8 = 0xA;

/// The close code of a frame the view may not send (RFC 6455 §7.4.1).
pub const CLOSE_PROTOCOL_ERROR: u16 = 1002;
/// The close code of a data type the view does not send (RFC 6455 §7.4.1).
pub const CLOSE_UNSUPPORTED: u16 = 1003;
/// The close code of text that is not UTF-8 (RFC 6455 §7.4.1).
pub const CLOSE_INVALID_DATA: u16 = 1007;

/// The longest control frame payload (RFC 6455 §5.5).
const MAX_CONTROL_PAYLOAD: u64 = 125;

/// One RFC 6455 frame with `FIN` set. A client's frame is masked with `mask`; a
/// server's is written unmasked.
#[must_use]
pub fn encode_frame(opcode: u8, payload: &[u8], mask: Option<[u8; 4]>) -> Vec<u8> {
    let mask_bit = if mask.is_some() { 0x80 } else { 0x00 };
    let mut out = Vec::with_capacity(payload.len() + 14);
    out.push(0x80 | (opcode & 0x0F));
    match u16::try_from(payload.len()) {
        Ok(len) if len < 126 => out.push(mask_bit | len.to_be_bytes()[1]),
        Ok(len) => {
            out.push(mask_bit | 126);
            out.extend_from_slice(&len.to_be_bytes());
        }
        Err(_) => {
            out.push(mask_bit | 127);
            out.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        }
    }
    match mask {
        Some(key) => {
            out.extend_from_slice(&key);
            out.extend(
                payload
                    .iter()
                    .enumerate()
                    .map(|(at, byte)| byte ^ key[at % 4]),
            );
        }
        None => out.extend_from_slice(payload),
    }
    out
}

/// What `ws` wrote, one event per frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outbound {
    /// A text or binary message: one frame, with valid UTF-8 for text.
    Message {
        /// Whether the frame is binary.
        binary: bool,
        /// The payload.
        data: Vec<u8>,
    },
    /// A close. `code` is `None` when the frame carries no status (RFC 6455
    /// §5.5.1); the wire has no such code, so the caller sends `1000` for it.
    Close {
        /// The status code, a code the wire carries.
        code: Option<u16>,
        /// The reason: valid UTF-8, at most 123 bytes.
        reason: String,
    },
    /// An unsolicited pong, dropped.
    Pong,
    /// A frame the view does not send: close with `code`, and read no more.
    Refuse {
        /// The close code to send.
        code: u16,
        /// A fixed reason naming the frame, never its payload.
        reason: &'static str,
    },
}

/// A frame header the parser has read: its first byte's fields, and the length
/// the payload declares.
struct Header {
    fin: bool,
    opcode: u8,
    len: u64,
    size: usize,
}

/// Reads one header from the front of `bytes`: `None` while it is incomplete, or
/// the refusal a header alone settles (reserved bits, a masked server frame).
fn header(bytes: &[u8]) -> Option<Result<Header, Outbound>> {
    let &first = bytes.first()?;
    let &second = bytes.get(1)?;
    let (len, size) = match second & 0x7F {
        126 => {
            let ext = bytes.get(2..4)?;
            (u64::from(u16::from_be_bytes([ext[0], ext[1]])), 4)
        }
        127 => {
            let ext = bytes.get(2..10)?;
            let mut eight = [0_u8; 8];
            eight.copy_from_slice(ext);
            (u64::from_be_bytes(eight), 10)
        }
        short => (u64::from(short), 2),
    };
    if first & 0x70 != 0 {
        return Some(Err(refuse(CLOSE_PROTOCOL_ERROR, "reserved bits are set")));
    }
    if second & 0x80 != 0 {
        return Some(Err(refuse(
            CLOSE_PROTOCOL_ERROR,
            "a server frame must not be masked",
        )));
    }
    Some(Ok(Header {
        fin: first & 0x80 != 0,
        opcode: first & 0x0F,
        len,
        size,
    }))
}

const fn refuse(code: u16, reason: &'static str) -> Outbound {
    Outbound::Refuse { code, reason }
}

/// Refusals a header settles before its payload arrives. `None` for a frame the
/// view reads.
fn check(header: &Header) -> Option<Outbound> {
    match header.opcode {
        OP_CONTINUATION => Some(refuse(
            CLOSE_UNSUPPORTED,
            "continuation frames are not sent",
        )),
        OP_PING => Some(refuse(
            CLOSE_UNSUPPORTED,
            "ping is not supported: a Blastit Node view cannot send pings",
        )),
        OP_TEXT | OP_BINARY if !header.fin => Some(refuse(
            CLOSE_UNSUPPORTED,
            "fragmented messages are not sent",
        )),
        OP_TEXT | OP_BINARY => None,
        OP_CLOSE | OP_PONG if !header.fin => Some(refuse(
            CLOSE_PROTOCOL_ERROR,
            "a control frame is fragmented",
        )),
        OP_CLOSE | OP_PONG if header.len > MAX_CONTROL_PAYLOAD => Some(refuse(
            CLOSE_PROTOCOL_ERROR,
            "a control frame is longer than 125 bytes",
        )),
        OP_CLOSE | OP_PONG => None,
        _ => Some(refuse(CLOSE_PROTOCOL_ERROR, "a reserved opcode")),
    }
}

/// Turns the bytes `ws` writes into [`Outbound`] events, across any chunking.
pub struct OutboundParser {
    buffer: Vec<u8>,
    max_payload: u64,
    refused: bool,
}

impl OutboundParser {
    /// A parser whose data frames carry at most `limits`' payload.
    #[must_use]
    pub fn new(limits: Limits) -> Self {
        Self {
            buffer: Vec::new(),
            max_payload: limits.max_payload() as u64,
            refused: false,
        }
    }

    /// Appends bytes `ws` wrote. Nothing is read once a frame is refused.
    pub fn feed(&mut self, bytes: &[u8]) {
        if !self.refused {
            self.buffer.extend_from_slice(bytes);
        }
    }

    /// The next complete frame, or `None` while it is incomplete or after a
    /// refusal.
    ///
    /// # Errors
    ///
    /// A frame whose declared payload is over the frame limit. The message names
    /// the lengths only, never the bytes.
    pub fn next_event(&mut self) -> Result<Option<Outbound>, String> {
        if self.refused {
            return Ok(None);
        }
        let Some(parsed) = header(&self.buffer) else {
            return Ok(None);
        };
        let header = match parsed {
            Ok(header) => header,
            Err(refusal) => return Ok(Some(self.stop(refusal))),
        };
        if let Some(refusal) = check(&header) {
            return Ok(Some(self.stop(refusal)));
        }
        if header.len > self.max_payload {
            return Err(format!(
                "a {} byte frame is over the {} byte limit",
                header.len, self.max_payload
            ));
        }
        let end = header.size + header.len as usize;
        let Some(payload) = self.buffer.get(header.size..end).map(<[u8]>::to_vec) else {
            return Ok(None);
        };
        self.buffer.drain(..end);
        Ok(Some(match header.opcode {
            OP_TEXT | OP_BINARY => self.message(header.opcode == OP_BINARY, payload),
            OP_CLOSE => close_of(&payload),
            _ => Outbound::Pong,
        }))
    }

    /// Stops reading and returns `refusal`.
    fn stop(&mut self, refusal: Outbound) -> Outbound {
        self.refused = true;
        self.buffer.clear();
        refusal
    }

    fn message(&mut self, binary: bool, data: Vec<u8>) -> Outbound {
        if !binary && std::str::from_utf8(&data).is_err() {
            return self.stop(refuse(CLOSE_INVALID_DATA, "text is not UTF-8"));
        }
        Outbound::Message { binary, data }
    }
}

/// A close frame's payload: none, or a status code and a UTF-8 reason.
fn close_of(payload: &[u8]) -> Outbound {
    match payload {
        [] => Outbound::Close {
            code: None,
            reason: String::new(),
        },
        [_] => refuse(CLOSE_PROTOCOL_ERROR, "a close frame is one byte"),
        [hi, lo, reason @ ..] => {
            let code = u16::from_be_bytes([*hi, *lo]);
            if !is_wire_close_code(code) {
                return refuse(CLOSE_PROTOCOL_ERROR, "a close code the wire does not carry");
            }
            match std::str::from_utf8(reason) {
                Ok(reason) => Outbound::Close {
                    code: Some(code),
                    reason: reason.to_owned(),
                },
                Err(_) => refuse(CLOSE_INVALID_DATA, "close reason is not UTF-8"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CLOSE_INVALID_DATA, CLOSE_PROTOCOL_ERROR, CLOSE_UNSUPPORTED, OP_BINARY, OP_CLOSE,
        OP_CONTINUATION, OP_PING, OP_PONG, OP_TEXT, Outbound, OutboundParser, encode_frame,
    };
    use blastit_frame::Limits;

    fn parser() -> OutboundParser {
        OutboundParser::new(Limits::default())
    }

    /// Every event until the parser has none left, or refuses.
    fn drain(parser: &mut OutboundParser) -> Vec<Outbound> {
        let mut events = Vec::new();
        while let Ok(Some(event)) = parser.next_event() {
            let stop = matches!(event, Outbound::Refuse { .. });
            events.push(event);
            if stop {
                break;
            }
        }
        events
    }

    #[test]
    fn a_server_frame_round_trips_in_all_three_lengths() {
        for size in [5_usize, 300, 70_000] {
            let payload = vec![b'a'; size];
            let mut p = parser();
            p.feed(&encode_frame(OP_BINARY, &payload, None));
            assert_eq!(
                drain(&mut p),
                vec![Outbound::Message {
                    binary: true,
                    data: payload
                }],
                "size {size}"
            );
        }
    }

    #[test]
    fn a_client_frame_is_masked_and_its_payload_xored() {
        let frame = encode_frame(OP_TEXT, b"hi", Some([1, 2, 3, 4]));
        assert_eq!(frame[0], 0x81, "FIN and text");
        assert_eq!(frame[1], 0x80 | 2, "masked, length 2");
        assert_eq!(&frame[2..6], &[1, 2, 3, 4]);
        assert_eq!(&frame[6..], &[b'h' ^ 1, b'i' ^ 2]);
    }

    #[test]
    fn a_frame_fed_one_byte_at_a_time_is_read_once_it_is_whole() {
        let frame = encode_frame(OP_TEXT, b"split", None);
        let mut p = parser();
        for byte in &frame[..frame.len() - 1] {
            p.feed(&[*byte]);
            assert_eq!(p.next_event(), Ok(None));
        }
        p.feed(&frame[frame.len() - 1..]);
        assert_eq!(
            drain(&mut p),
            vec![Outbound::Message {
                binary: false,
                data: b"split".to_vec()
            }]
        );
    }

    #[test]
    fn a_pong_is_dropped_and_the_frame_after_it_is_read() {
        let mut p = parser();
        p.feed(&encode_frame(OP_PONG, b"", None));
        p.feed(&encode_frame(OP_TEXT, b"x", None));
        assert_eq!(
            drain(&mut p),
            vec![
                Outbound::Pong,
                Outbound::Message {
                    binary: false,
                    data: b"x".to_vec()
                }
            ]
        );
    }

    #[test]
    fn a_ping_continuation_or_fragment_is_refused_with_1003() {
        let cases = [
            encode_frame(OP_PING, b"", None),
            encode_frame(OP_CONTINUATION, b"x", None),
            vec![OP_TEXT, 1, b'x'],
        ];
        for frame in cases {
            let mut p = parser();
            p.feed(&frame);
            assert!(
                matches!(
                    drain(&mut p).as_slice(),
                    [Outbound::Refuse {
                        code: CLOSE_UNSUPPORTED,
                        ..
                    }]
                ),
                "frame {frame:?}"
            );
        }
    }

    #[test]
    fn reserved_bits_masked_server_frames_and_reserved_opcodes_are_1002() {
        let cases = [
            vec![0x80 | 0x40 | OP_TEXT, 1, b'x'],
            vec![0x80 | OP_TEXT, 0x80 | 1, 0, 0, 0, 0, b'x'],
            vec![0x80 | 0x3, 0],
        ];
        for frame in cases {
            let mut p = parser();
            p.feed(&frame);
            assert!(
                matches!(
                    drain(&mut p).as_slice(),
                    [Outbound::Refuse {
                        code: CLOSE_PROTOCOL_ERROR,
                        ..
                    }]
                ),
                "frame {frame:?}"
            );
        }
    }

    #[test]
    fn a_close_reads_its_code_and_reason_and_an_empty_one_has_none() {
        let mut close = 1001_u16.to_be_bytes().to_vec();
        close.extend_from_slice(b"bye");
        let mut p = parser();
        p.feed(&encode_frame(OP_CLOSE, &close, None));
        p.feed(&encode_frame(OP_CLOSE, b"", None));
        assert_eq!(
            drain(&mut p),
            vec![
                Outbound::Close {
                    code: Some(1001),
                    reason: "bye".to_owned()
                },
                Outbound::Close {
                    code: None,
                    reason: String::new()
                },
            ]
        );
    }

    #[test]
    fn a_close_with_an_unsendable_code_or_bad_text_is_refused() {
        let mut bad_code = 1005_u16.to_be_bytes().to_vec();
        bad_code.push(b'x');
        let mut bad_text = 1000_u16.to_be_bytes().to_vec();
        bad_text.push(0xFF);
        let cases = [
            (bad_code, CLOSE_PROTOCOL_ERROR),
            (bad_text, CLOSE_INVALID_DATA),
            (vec![0x03], CLOSE_PROTOCOL_ERROR),
        ];
        for (payload, want) in cases {
            let mut p = parser();
            p.feed(&encode_frame(OP_CLOSE, &payload, None));
            assert!(
                matches!(drain(&mut p).as_slice(), [Outbound::Refuse { code, .. }] if *code == want),
                "close {payload:?}"
            );
        }
    }

    #[test]
    fn a_text_message_that_is_not_utf8_is_refused_with_1007() {
        let mut p = parser();
        p.feed(&encode_frame(OP_TEXT, &[0xFF, 0xFE], None));
        assert!(matches!(
            drain(&mut p).as_slice(),
            [Outbound::Refuse {
                code: CLOSE_INVALID_DATA,
                ..
            }]
        ));
    }

    #[test]
    fn a_frame_over_the_limit_is_an_error_before_its_bytes_arrive() {
        let limits = Limits::new(1024).unwrap_or(Limits::default());
        let mut p = OutboundParser::new(limits);
        let mut header = vec![0x80 | OP_BINARY, 127];
        header.extend_from_slice(&(1_u64 << 30).to_be_bytes());
        p.feed(&header);
        let err = p.next_event().err().unwrap_or_default();
        assert!(err.contains("1073741824"), "{err}");
        assert!(err.contains("1015"), "{err}");
    }
}
