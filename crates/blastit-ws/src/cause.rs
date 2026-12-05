//! Why a frame is refused, and the close code that refusal carries (RFC 6455 §7.4.1).

/// The close code of a frame the peer may not send (RFC 6455 §7.4.1).
pub const CLOSE_PROTOCOL_ERROR: u16 = 1002;
/// The close code of a data type the profile does not read (RFC 6455 §7.4.1).
pub const CLOSE_UNSUPPORTED: u16 = 1003;
/// The close code of text that is not UTF-8 (RFC 6455 §7.4.1).
pub const CLOSE_INVALID_DATA: u16 = 1007;
/// The close code of a message over the limit (RFC 6455 §7.4.1).
pub const CLOSE_TOO_BIG: u16 = 1009;
/// The close code of a normal close, and of a client that sent no code.
pub const CLOSE_NORMAL: u16 = 1000;
/// The close code of an endpoint that goes away: a dropped connection, an idle
/// socket or a shutdown.
pub const CLOSE_GOING_AWAY: u16 = 1001;
/// The close code of a server that cannot serve the socket (RFC 6455 §7.4.1).
pub const CLOSE_INTERNAL_ERROR: u16 = 1011;

/// A frame RFC 6455 forbids, or one the decoder's profile does not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// An RSV bit is set. No extension is negotiated, so every RSV bit is an error,
    /// `permessage-deflate`'s RSV1 included (RFC 6455 §5.2).
    ReservedBits,
    /// An opcode the RFC reserves (RFC 6455 §5.2).
    ReservedOpcode,
    /// A server frame is masked (RFC 6455 §5.1).
    MaskedServerFrame,
    /// A client frame is not masked (RFC 6455 §5.1).
    UnmaskedClientFrame,
    /// A 64-bit length has its most significant bit set (RFC 6455 §5.2).
    LengthTopBit,
    /// A length is not in its shortest form: `126` for a length under 126, or `127`
    /// for one under 65536 (RFC 6455 §5.2).
    NonMinimalLength,
    /// A continuation frame follows no fragmented message (RFC 6455 §5.4).
    ContinuationWithoutStart,
    /// A data frame starts before the fragmented message before it is finished.
    MessageStartedInside,
    /// A control frame has FIN clear (RFC 6455 §5.5).
    ControlFragmented,
    /// A control frame carries more than 125 payload bytes (RFC 6455 §5.5).
    ControlTooLong,
    /// A close frame carries one byte: a status code is two (RFC 6455 §5.5.1).
    CloseOneByte,
    /// A close frame carries a status code the wire does not carry (RFC 6455 §7.4).
    CloseCode,
    /// A ping, which the server profile does not read.
    Ping,
    /// A continuation frame, which the server profile does not read.
    Continuation,
    /// A fragmented message, which the server profile does not read.
    Fragmented,
    /// Text that is not UTF-8 (RFC 6455 §5.6).
    InvalidUtf8Text,
    /// A close reason that is not UTF-8 (RFC 6455 §7.4).
    InvalidUtf8Reason,
}

impl Cause {
    /// The close code the peer is sent for this refusal.
    #[must_use]
    pub const fn code(self) -> u16 {
        match self {
            Self::Ping | Self::Continuation | Self::Fragmented => CLOSE_UNSUPPORTED,
            Self::InvalidUtf8Text | Self::InvalidUtf8Reason => CLOSE_INVALID_DATA,
            _ => CLOSE_PROTOCOL_ERROR,
        }
    }

    /// A fixed reason for the close. It names the frame and never its payload.
    #[must_use]
    pub const fn text(self) -> &'static str {
        match self {
            Self::ReservedBits => "reserved bits are set",
            Self::ReservedOpcode => "a reserved opcode",
            Self::MaskedServerFrame => "a server frame must not be masked",
            Self::UnmaskedClientFrame => "a client frame must be masked",
            Self::LengthTopBit => "a frame length has its top bit set",
            Self::NonMinimalLength => "a frame length is not in its shortest form",
            Self::ContinuationWithoutStart => "a continuation frame follows no message",
            Self::MessageStartedInside => "a message starts before the last one ends",
            Self::ControlFragmented => "a control frame is fragmented",
            Self::ControlTooLong => "a control frame is longer than 125 bytes",
            Self::CloseOneByte => "a close frame is one byte",
            Self::CloseCode => "a close code the wire does not carry",
            Self::Ping => "pings are not supported",
            Self::Continuation => "continuation frames are not supported",
            Self::Fragmented => "fragmented messages are not supported",
            Self::InvalidUtf8Text => "text is not UTF-8",
            Self::InvalidUtf8Reason => "close reason is not UTF-8",
        }
    }
}

/// A frame the decoder does not read. The connection closes with [`Error::code`],
/// and the decoder stays failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The frame breaks RFC 6455 or the decoder's profile.
    Refused(Cause),
    /// The frame, or the message it extends, is over the decoder's limit.
    TooLarge {
        /// The payload the message would reach, in bytes.
        declared: u64,
        /// The limit it is over, in bytes.
        limit: usize,
    },
}

impl Error {
    /// The close code the peer is sent for this refusal.
    #[must_use]
    pub const fn code(self) -> u16 {
        match self {
            Self::Refused(cause) => cause.code(),
            Self::TooLarge { .. } => CLOSE_TOO_BIG,
        }
    }

    /// The reason the close carries: a static text, never a byte of the payload.
    #[must_use]
    pub const fn text(self) -> &'static str {
        match self {
            Self::Refused(cause) => cause.text(),
            Self::TooLarge { .. } => "message is too large",
        }
    }
}
