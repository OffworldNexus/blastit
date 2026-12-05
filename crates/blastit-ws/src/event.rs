//! What a decoder reads.

use std::fmt;

/// One complete message or control frame the decoder read.
///
/// The [`fmt::Debug`] output names a payload's length and never its bytes.
#[derive(Clone, PartialEq, Eq)]
pub enum Event {
    /// A text message: valid UTF-8 (RFC 6455 §5.6).
    Text(String),
    /// A binary message.
    Binary(Vec<u8>),
    /// A ping's payload, at most 125 bytes. Both roles read a ping, and the caller
    /// answers it.
    Ping(Vec<u8>),
    /// A pong's payload. An unsolicited pong is legal (RFC 6455 §5.5.3), so a caller
    /// that sent no ping drops it.
    Pong(Vec<u8>),
    /// A close frame. `code` is `None` when the frame carries no status (RFC 6455
    /// §7.1.5). The reply to such a frame is `1000`, since `1005` is never sent.
    /// `reason` is at most 123 bytes of UTF-8.
    Close {
        /// The status code the peer sent, if it sent one.
        code: Option<u16>,
        /// The reason the peer gave.
        reason: String,
    },
}

impl fmt::Debug for Event {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(text) => write!(f, "Text({} bytes)", text.len()),
            Self::Binary(data) => write!(f, "Binary({} bytes)", data.len()),
            Self::Ping(data) => write!(f, "Ping({} bytes)", data.len()),
            Self::Pong(data) => write!(f, "Pong({} bytes)", data.len()),
            Self::Close { code, reason } => write!(
                f,
                "Close {{ code: {code:?}, reason: {} bytes }}",
                reason.len()
            ),
        }
    }
}
