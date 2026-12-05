//! One inbound item waiting for the view's admission: a client message, or the
//! pong that answers a ping the view sent (ADR-0018 point 8). A pong is inbound
//! like a message, so it waits for credit and room, and it spends window the same
//! way. It is never a message.

use blastit_frame::{Frame, WsMessage};

/// What `http` sends the view on `WS_RECV`, held until the view has the credit and
/// the room for it.
pub(super) enum Inbound {
    /// A text or binary message.
    Message(WsMessage),
    /// A pong's application data, sent as `WS_PONG`.
    Pong(Vec<u8>),
}

impl Inbound {
    /// The payload bytes, as the decoder and the buffer budget count them.
    pub(super) fn len(&self) -> usize {
        match self {
            Self::Message(WsMessage::Text(text)) => text.len(),
            Self::Message(WsMessage::Bytes(bytes)) => bytes.len(),
            Self::Pong(data) => data.len(),
        }
    }

    /// The credit the item costs: its length, and never less than one.
    pub(super) fn credit(&self) -> u32 {
        u32::try_from(self.len()).unwrap_or(u32::MAX).max(1)
    }

    /// The frame that carries the item to the view.
    pub(super) fn into_frame(self) -> Frame {
        match self {
            Self::Message(message) => Frame::WsRecv(message),
            Self::Pong(data) => Frame::WsPong(data),
        }
    }
}
