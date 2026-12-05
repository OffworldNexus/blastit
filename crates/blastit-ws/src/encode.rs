//! Encoding one frame (RFC 6455 §5.2).

/// The continuation opcode (RFC 6455 §5.2).
pub const OP_CONTINUATION: u8 = 0x0;
/// The text opcode.
pub const OP_TEXT: u8 = 0x1;
/// The binary opcode.
pub const OP_BINARY: u8 = 0x2;
/// The close opcode.
pub const OP_CLOSE: u8 = 0x8;
/// The ping opcode.
pub const OP_PING: u8 = 0x9;
/// The pong opcode.
pub const OP_PONG: u8 = 0xA;

/// The longest control frame payload (RFC 6455 §5.5): a ping, a pong or a close.
pub const CONTROL_PAYLOAD_MAX: u64 = 125;

/// One complete frame, FIN set, carrying `payload`.
///
/// `mask` is `Some(key)` for a client's frame, which RFC 6455 requires masked: the
/// payload is XORed with the key, and the key follows the length. A server's frame
/// is `None` and unmasked. The caller supplies the key, so the codec never draws
/// randomness. `opcode` is taken from its low nibble.
#[must_use]
pub fn encode_frame(opcode: u8, payload: &[u8], mask: Option<[u8; 4]>) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len().saturating_add(14));
    out.push(0x80 | (opcode & 0x0F));
    let mask_bit = if mask.is_some() { 0x80 } else { 0x00 };
    push_length(&mut out, mask_bit, payload.len());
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

/// The length field: the length itself below 126, then 126 and a 16-bit length up
/// to `u16::MAX`, and past that 127 and a 64-bit length.
fn push_length(out: &mut Vec<u8>, mask_bit: u8, len: usize) {
    let len = u64::try_from(len).unwrap_or(u64::MAX);
    if len < 126 {
        out.push(mask_bit | len.to_be_bytes()[7]);
    } else if let Ok(short) = u16::try_from(len) {
        out.push(mask_bit | 126);
        out.extend_from_slice(&short.to_be_bytes());
    } else {
        out.push(mask_bit | 127);
        out.extend_from_slice(&len.to_be_bytes());
    }
}
