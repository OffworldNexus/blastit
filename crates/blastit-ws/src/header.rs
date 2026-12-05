//! One frame's header (RFC 6455 §5.2), read off the front of the buffered bytes.

use crate::cause::Cause;
use crate::decoder::Role;
use crate::encode::{OP_BINARY, OP_CLOSE, OP_CONTINUATION, OP_PING, OP_PONG, OP_TEXT};

/// The opcodes RFC 6455 defines. Every other value is reserved (RFC 6455 §5.2), and
/// a header with one is refused before anything else is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Opcode {
    Continuation,
    Text,
    Binary,
    Close,
    Ping,
    Pong,
}

impl Opcode {
    fn from_nibble(nibble: u8) -> Option<Self> {
        match nibble {
            OP_CONTINUATION => Some(Self::Continuation),
            OP_TEXT => Some(Self::Text),
            OP_BINARY => Some(Self::Binary),
            OP_CLOSE => Some(Self::Close),
            OP_PING => Some(Self::Ping),
            OP_PONG => Some(Self::Pong),
            _ => None,
        }
    }
}

/// A frame header read in full.
pub(crate) struct Header {
    /// FIN: this frame ends its message.
    pub(crate) fin: bool,
    /// The opcode.
    pub(crate) opcode: Opcode,
    /// The mask key of a masked frame.
    pub(crate) mask: Option<[u8; 4]>,
    /// The declared payload length.
    pub(crate) len: u64,
    /// The header's size in bytes, mask key included.
    pub(crate) size: usize,
}

/// Reads the header at the front of `buffer`, or `Ok(None)` while it is incomplete.
///
/// A refusal the header alone settles is returned as soon as the bytes that show
/// it have arrived, so a frame is refused before its payload is buffered.
pub(crate) fn read_header(buffer: &[u8], role: Role) -> Result<Option<Header>, Cause> {
    let Some(&first) = buffer.first() else {
        return Ok(None);
    };
    if first & 0x70 != 0 {
        return Err(Cause::ReservedBits);
    }
    let opcode = Opcode::from_nibble(first & 0x0F).ok_or(Cause::ReservedOpcode)?;
    let Some(&second) = buffer.get(1) else {
        return Ok(None);
    };
    let masked = second & 0x80 != 0;
    match (role, masked) {
        (Role::Server, true) => return Err(Cause::MaskedServerFrame),
        (Role::Client, false) => return Err(Cause::UnmaskedClientFrame),
        _ => {}
    }
    let (len, mut size): (u64, usize) = match second & 0x7F {
        126 => {
            let Some(&[hi, lo]) = buffer.get(2..4) else {
                return Ok(None);
            };
            let len = u64::from(u16::from_be_bytes([hi, lo]));
            if len < 126 {
                return Err(Cause::NonMinimalLength);
            }
            (len, 4)
        }
        127 => {
            let Some(&[a, b, c, d, e, f, g, h]) = buffer.get(2..10) else {
                return Ok(None);
            };
            let len = u64::from_be_bytes([a, b, c, d, e, f, g, h]);
            if len & (1_u64 << 63) != 0 {
                return Err(Cause::LengthTopBit);
            }
            if len <= u64::from(u16::MAX) {
                return Err(Cause::NonMinimalLength);
            }
            (len, 10)
        }
        short => (u64::from(short), 2),
    };
    let mask = if masked {
        let Some(&[k0, k1, k2, k3]) = buffer.get(size..size + 4) else {
            return Ok(None);
        };
        size += 4;
        Some([k0, k1, k2, k3])
    } else {
        None
    };
    Ok(Some(Header {
        fin: first & 0x80 != 0,
        opcode,
        mask,
        len,
        size,
    }))
}

/// The payload `raw` carries, unmasked with `mask` when it has one (RFC 6455 §5.3).
pub(crate) fn unmask(raw: &[u8], mask: Option<[u8; 4]>) -> Vec<u8> {
    match mask {
        Some(key) => raw
            .iter()
            .enumerate()
            .map(|(at, byte)| byte ^ key[at % 4])
            .collect(),
        None => raw.to_vec(),
    }
}
