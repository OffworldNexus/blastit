//! The RFC 6455 framing the shim re-frames websocket messages with (ADR-0018
//! point 8). SPIKE (ADR-0018 S0), not shipped.
//!
//! `ws` writes server frames (unmasked) into the upgraded socket, and it reads
//! client frames (masked). [`parse`] turns the first kind into messages and
//! [`encode`] builds the second, so the library runs unchanged. Only the subset
//! the spike needs is here: single-frame messages, no extensions, no
//! continuation frames, and payloads up to [`MAX_PAYLOAD`].

/// The largest payload the spike accepts in one frame.
pub const MAX_PAYLOAD: usize = 1024 * 1024;

/// One decoded frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WsFrame {
    /// The FIN bit.
    pub fin: bool,
    /// The opcode (`0x1` text, `0x2` binary, `0x8` close, `0x9` ping, `0xA` pong).
    pub opcode: u8,
    /// The unmasked payload.
    pub payload: Vec<u8>,
}

/// Decodes the first frame of `buf`.
///
/// Returns the number of bytes consumed with the frame, or `None` while the
/// frame is incomplete. The payload is never part of an error message.
///
/// # Errors
///
/// Reserved bits, a control frame that is fragmented or longer than 125 bytes,
/// or a payload over [`MAX_PAYLOAD`].
pub fn parse(buf: &[u8]) -> Result<Option<(usize, WsFrame)>, String> {
    let (Some(&first), Some(&second)) = (buf.first(), buf.get(1)) else {
        return Ok(None);
    };
    if first & 0x70 != 0 {
        return Err("reserved bits are set, and no extension is negotiated".to_owned());
    }
    let fin = first & 0x80 != 0;
    let opcode = first & 0x0f;
    let masked = second & 0x80 != 0;
    let (len, mut at) = match second & 0x7f {
        126 => match buf.get(2..4) {
            Some(bytes) => (u64::from(u16::from_be_bytes([bytes[0], bytes[1]])), 4),
            None => return Ok(None),
        },
        127 => match buf.get(2..10) {
            Some(bytes) => {
                let mut array = [0_u8; 8];
                array.copy_from_slice(bytes);
                (u64::from_be_bytes(array), 10)
            }
            None => return Ok(None),
        },
        short => (u64::from(short), 2),
    };
    if opcode >= 0x8 && (!fin || len > 125) {
        return Err("a control frame is fragmented or longer than 125 bytes".to_owned());
    }
    if len > MAX_PAYLOAD as u64 {
        return Err("a frame payload is over the spike ceiling".to_owned());
    }
    let len = usize::try_from(len).map_err(|_| "a frame length does not fit".to_owned())?;
    let mask = if masked {
        let Some(bytes) = buf.get(at..at + 4) else {
            return Ok(None);
        };
        let key = [bytes[0], bytes[1], bytes[2], bytes[3]];
        at += 4;
        Some(key)
    } else {
        None
    };
    let Some(body) = buf.get(at..at + len) else {
        return Ok(None);
    };
    let mut payload = body.to_vec();
    if let Some(key) = mask {
        for (index, byte) in payload.iter_mut().enumerate() {
            *byte ^= key[index % 4];
        }
    }
    Ok(Some((
        at + len,
        WsFrame {
            fin,
            opcode,
            payload,
        },
    )))
}

/// Builds one final frame with `opcode` and `payload`. A `mask` makes it a
/// client frame, as RFC 6455 requires of every frame a client sends.
pub fn encode(opcode: u8, payload: &[u8], mask: Option<[u8; 4]>) -> Vec<u8> {
    let mask_bit = if mask.is_some() { 0x80 } else { 0x00 };
    let mut out = Vec::with_capacity(payload.len() + 14);
    out.push(0x80 | (opcode & 0x0f));
    if payload.len() < 126 {
        out.push(mask_bit | payload.len() as u8);
    } else if let Ok(short) = u16::try_from(payload.len()) {
        out.push(mask_bit | 126);
        out.extend_from_slice(&short.to_be_bytes());
    } else {
        out.push(mask_bit | 127);
        out.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    }
    match mask {
        Some(key) => {
            out.extend_from_slice(&key);
            out.extend(
                payload
                    .iter()
                    .enumerate()
                    .map(|(index, byte)| byte ^ key[index % 4]),
            );
        }
        None => out.extend_from_slice(payload),
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{encode, parse};

    #[test]
    fn a_masked_client_frame_is_read_back_unmasked() {
        let key = [0x37, 0xfa, 0x21, 0x3d];
        let bytes = encode(0x1, b"hello-spike", Some(key));
        let Ok(Some((used, frame))) = parse(&bytes) else {
            panic!("a complete frame must parse");
        };
        assert_eq!(used, bytes.len());
        assert!(frame.fin);
        assert_eq!(frame.opcode, 0x1);
        assert_eq!(frame.payload, b"hello-spike");
    }

    #[test]
    fn a_partial_frame_waits_and_a_long_one_uses_the_16_bit_length() {
        let long = vec![7_u8; 300];
        let bytes = encode(0x2, &long, None);
        assert_eq!(bytes[1], 126);
        assert!(matches!(parse(&bytes[..10]), Ok(None)));
        let Ok(Some((used, frame))) = parse(&bytes) else {
            panic!("a complete frame must parse");
        };
        assert_eq!(used, bytes.len());
        assert_eq!(frame.payload, long);
    }
}
