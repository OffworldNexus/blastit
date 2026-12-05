//! Helpers the codec's integration tests share: real frame bytes, and the events
//! and refusals a decoder gives back for them, in both roles.

#![allow(dead_code)]

use blastit_ws::{Cause, Decoder, Error, Event, Limits, Role, encode_frame};

/// The mask key every test client frame is masked with.
pub const MASK: [u8; 4] = [0x37, 0xfa, 0x21, 0x3d];

/// Every event `wire` yields when it arrives in one chunk, or the first refusal.
pub fn read_all(role: Role, wire: &[u8]) -> Result<Vec<Event>, Error> {
    read_with(Decoder::new(role, Limits::default()), wire)
}

/// As [`read_all`], with the decoder the caller built.
pub fn read_with(mut decoder: Decoder, wire: &[u8]) -> Result<Vec<Event>, Error> {
    decoder.push(wire);
    drain(&mut decoder)
}

/// Every event the decoder has ready, or its refusal.
pub fn drain(decoder: &mut Decoder) -> Result<Vec<Event>, Error> {
    let mut events = Vec::new();
    while let Some(event) = decoder.next_event()? {
        events.push(event);
    }
    Ok(events)
}

/// The refusal `wire` ends in for `role`, or `None` when it reads cleanly.
pub fn refusal(role: Role, wire: &[u8]) -> Option<Error> {
    read_all(role, wire).err()
}

/// Asserts that `wire` is refused for `role` with `want`, and that the close code
/// is the one RFC 6455 gives it.
pub fn assert_refused(role: Role, wire: &[u8], want: Cause) {
    match refusal(role, wire) {
        Some(err) => {
            assert_eq!(err, Error::Refused(want), "{role:?}");
            assert_eq!(err.code(), want.code(), "{role:?}");
        }
        None => panic!("{role:?}: {want:?} was read without a refusal"),
    }
}

/// A frame whose first byte is `first` (FIN, RSV bits and opcode), with a payload
/// under 126 bytes, masked with [`MASK`] when `masked`. It lets a test write the
/// frames `encode_frame` will not: fragments, reserved bits and opcodes.
pub fn raw(first: u8, masked: bool, payload: &[u8]) -> Vec<u8> {
    assert!(payload.len() < 126, "raw frames are short");
    let mask_bit = if masked { 0x80 } else { 0x00 };
    let mut out = vec![first, mask_bit | payload.len() as u8];
    if masked {
        out.extend_from_slice(&MASK);
        out.extend(
            payload
                .iter()
                .enumerate()
                .map(|(at, byte)| byte ^ MASK[at % 4]),
        );
    } else {
        out.extend_from_slice(payload);
    }
    out
}

/// A complete frame as `role`'s peer writes it: a server's unmasked, a client's
/// masked.
pub fn frame_for(role: Role, opcode: u8, payload: &[u8]) -> Vec<u8> {
    match role {
        Role::Server => encode_frame(opcode, payload, None),
        Role::Client => encode_frame(opcode, payload, Some(MASK)),
    }
}
