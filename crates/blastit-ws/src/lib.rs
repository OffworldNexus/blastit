//! The one RFC 6455 websocket codec (ADR-0018 point 8): frame encoding, masking
//! and decoding with message reassembly. It is sans-IO: it reads no socket, starts
//! no thread, and takes no clock, environment variable or random number. The caller
//! supplies every mask key and feeds the bytes it read.
//!
//! [`Role`] names whose frames a [`Decoder`] reads. [`Role::Server`] reads the
//! unmasked frames a server writes, and [`Role::Client`] the masked frames a
//! browser writes. The server profile is the restricted one the Node view speaks:
//! it reads no continuation and no fragmented message, and refuses each with
//! `1003`. A ping is read like any control frame. Every other RFC 6455 violation is
//! refused with `1002`, text that is not UTF-8 with `1007`, and a frame or message
//! over the limit with `1009` ([`Error::code`]).
//!
//! The codec decides nothing about what to send back. It reports [`Event`]s and
//! refusals, and the caller answers them.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod cause;
mod close;
mod decoder;
mod encode;
mod event;
mod header;
mod limits;

pub use cause::{
    CLOSE_GOING_AWAY, CLOSE_INTERNAL_ERROR, CLOSE_INVALID_DATA, CLOSE_NORMAL, CLOSE_PROTOCOL_ERROR,
    CLOSE_TOO_BIG, CLOSE_UNSUPPORTED, Cause, Error,
};
pub use close::{WS_CLOSE_REASON_MAX, is_valid_close_code};
pub use decoder::{Decoder, Role};
pub use encode::{
    CONTROL_PAYLOAD_MAX, OP_BINARY, OP_CLOSE, OP_CONTINUATION, OP_PING, OP_PONG, OP_TEXT,
    encode_frame,
};
pub use event::Event;
pub use limits::{DEFAULT_MAX_MESSAGE, Limits};
