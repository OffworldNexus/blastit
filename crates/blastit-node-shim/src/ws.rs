//! The RFC 6455 policy the Node facade applies to the frames `ws` writes (ADR-0018 point 8).
//!
//! `ws` and `@hono/node-ws` read and write real RFC 6455 frames, so the facade
//! re-frames: [`encode_frame`] builds the frames `ws` reads (a client's are
//! masked, as `ws` requires), and [`OutboundParser`] turns the frames `ws`
//! writes back into the messages `WS_SEND` carries. The framing and its tests are
//! `blastit-ws`'s, the one codec `http` shares. This module owns only the view's
//! side: what to do with each event, and the reason a refusal carries. It depends
//! on no HTTP crate.
//!
//! The decision on control and continuation frames (the view never sends them):
//!
//! - **Ping** is an event: the view sends it on as a `WS_SEND` ping, and `http`
//!   writes it. A ping over 125 bytes, or one that is not final, is a malformed
//!   control frame and closes `1002`, as for any control frame.
//! - **Pong** is dropped. An unsolicited pong is legal (RFC 6455 §5.5.3). A pong
//!   that answers a ping is relayed by `http`, and the view sees it as `WS_PONG`.
//! - **Continuation and a fragmented message** close the socket `1003`
//!   (unsupported data): the view never fragments.
//! - **Reserved opcodes, reserved bits, a masked server frame, a length that is not
//!   minimal, or a close code the wire does not carry** close it `1002` (protocol
//!   error). Text that is not UTF-8 closes it `1007`.
//! - **A frame over the frame limit**, a control frame included, is a fault: the
//!   view ends, and no part of it is sent.
//!
//! A refusal stops the parser; the caller sends the close, and the scheduler's
//! `WS_DISCONNECT` finishes the stream as usual.

use std::fmt;

use blastit_frame::Limits;
use blastit_ws::{Cause, Decoder, Error, Event, Limits as WsLimits, Role};

pub use blastit_ws::{
    CLOSE_INVALID_DATA, CLOSE_PROTOCOL_ERROR, CLOSE_UNSUPPORTED, OP_BINARY, OP_CLOSE,
    OP_CONTINUATION, OP_PING, OP_PONG, OP_TEXT, encode_frame,
};

/// What `ws` wrote, one event per frame.
#[derive(Clone, PartialEq, Eq)]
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
    /// A ping the view sends on as a `WS_SEND` ping: its application data.
    Ping(Vec<u8>),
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

/// The debug form names a payload's length and never its bytes: a view's log must
/// not carry what `ws` wrote.
impl fmt::Debug for Outbound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Message { binary, data } => f
                .debug_struct("Message")
                .field("binary", binary)
                .field("bytes", &data.len())
                .finish(),
            Self::Close { code, reason } => f
                .debug_struct("Close")
                .field("code", code)
                .field("reason_bytes", &reason.len())
                .finish(),
            Self::Ping(data) => f.debug_struct("Ping").field("bytes", &data.len()).finish(),
            Self::Pong => f.write_str("Pong"),
            Self::Refuse { code, reason } => f
                .debug_struct("Refuse")
                .field("code", code)
                .field("reason", reason)
                .finish(),
        }
    }
}

/// Turns the bytes `ws` writes into [`Outbound`] events, across any chunking.
pub struct OutboundParser {
    decoder: Decoder,
    refused: bool,
}

impl OutboundParser {
    /// A parser whose frames, control frames included, carry at most `limits`'
    /// payload.
    #[must_use]
    pub fn new(limits: Limits) -> Self {
        Self {
            decoder: Decoder::new(Role::Server, WsLimits::new(limits.max_payload())),
            refused: false,
        }
    }

    /// Appends bytes `ws` wrote. Nothing is read once a frame is refused.
    pub fn feed(&mut self, bytes: &[u8]) {
        if !self.refused {
            self.decoder.push(bytes);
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
        match self.decoder.next_event() {
            Ok(None) => Ok(None),
            Ok(Some(event)) => Ok(Some(self.outbound(event))),
            Err(Error::Refused(cause)) => Ok(Some(self.stop(cause))),
            Err(Error::TooLarge { declared, limit }) => Err(format!(
                "a {declared} byte frame is over the {limit} byte limit"
            )),
        }
    }

    /// Stops reading and returns the refusal for `cause`.
    fn stop(&mut self, cause: Cause) -> Outbound {
        self.refused = true;
        Outbound::Refuse {
            code: cause.code(),
            reason: view_reason(cause),
        }
    }

    /// What the view does with one event the codec read.
    fn outbound(&mut self, event: Event) -> Outbound {
        match event {
            Event::Text(text) => Outbound::Message {
                binary: false,
                data: text.into_bytes(),
            },
            Event::Binary(data) => Outbound::Message { binary: true, data },
            Event::Ping(data) => Outbound::Ping(data),
            Event::Pong(_) => Outbound::Pong,
            Event::Close { code, reason } => Outbound::Close { code, reason },
        }
    }
}

/// The reason the view gives for a refusal. The two 1003 refusals name what the
/// view never sends; every other refusal keeps the codec's fixed text.
const fn view_reason(cause: Cause) -> &'static str {
    match cause {
        Cause::Continuation => "continuation frames are not sent",
        Cause::Fragmented => "fragmented messages are not sent",
        other => other.text(),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CLOSE_PROTOCOL_ERROR, CLOSE_UNSUPPORTED, OP_CONTINUATION, OP_PING, OP_PONG, OP_TEXT,
        Outbound, OutboundParser, encode_frame,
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
    fn a_ping_is_an_outbound_ping_with_its_payload() {
        let mut p = parser();
        p.feed(&encode_frame(OP_PING, b"beat", None));
        assert_eq!(drain(&mut p), vec![Outbound::Ping(b"beat".to_vec())]);
    }

    #[test]
    fn a_malformed_ping_is_refused_1002_never_1003() {
        // Over 125 bytes, and FIN clear: both are malformed control frames.
        let long = encode_frame(OP_PING, &[7; 126], None);
        let fragmented = vec![OP_PING, 1, b'x'];
        for frame in [long, fragmented] {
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
    fn a_continuation_or_fragment_is_refused_with_1003() {
        let cases = [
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
    fn the_two_1003_refusals_name_what_the_view_never_sends() {
        let cases = [
            (
                encode_frame(OP_CONTINUATION, b"x", None),
                "continuation frames are not sent",
            ),
            (vec![OP_TEXT, 1, b'x'], "fragmented messages are not sent"),
        ];
        for (frame, reason) in cases {
            let mut p = parser();
            p.feed(&frame);
            assert_eq!(
                drain(&mut p),
                vec![Outbound::Refuse {
                    code: CLOSE_UNSUPPORTED,
                    reason
                }],
                "frame {frame:?}"
            );
        }
    }

    #[test]
    fn a_control_frame_over_the_frame_limit_is_a_fault_that_names_the_limit() {
        // A 16-byte frame limit leaves 7 payload bytes: a pong or a close of 8 is over.
        let Ok(limits) = Limits::new(16) else {
            panic!("16 is a valid frame limit");
        };
        for frame in [
            encode_frame(OP_PONG, &[7; 8], None),
            encode_frame(super::OP_CLOSE, &[7; 8], None),
        ] {
            let mut p = OutboundParser::new(limits);
            p.feed(&frame);
            assert_eq!(
                p.next_event(),
                Err("a 8 byte frame is over the 7 byte limit".to_owned())
            );
        }
    }

    #[test]
    fn the_debug_form_of_an_outbound_frame_names_lengths_and_never_the_bytes() {
        let secret = "hunter2-secret".to_owned();
        let shown = [
            format!(
                "{:?}",
                Outbound::Message {
                    binary: false,
                    data: secret.clone().into_bytes()
                }
            ),
            format!(
                "{:?}",
                Outbound::Close {
                    code: Some(1000),
                    reason: secret.clone()
                }
            ),
        ];
        for text in shown {
            assert!(!text.contains("hunter2"), "{text}");
        }
    }
}
