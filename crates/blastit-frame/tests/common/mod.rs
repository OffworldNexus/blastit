//! Helpers shared by the frame tests.

use blastit_frame::TypeCode;

/// One frame of kind `ty` on stream 9, with `payload` as its body, built by
/// hand so that its payload can be anything, including what the encoder refuses.
pub fn frame_with_payload(ty: TypeCode, payload: &[u8]) -> Vec<u8> {
    let mut wire = Vec::new();
    let length = u32::try_from(5 + payload.len()).expect("a small payload");
    wire.extend_from_slice(&length.to_le_bytes());
    wire.push(ty.code());
    wire.extend_from_slice(&9u32.to_le_bytes());
    wire.extend_from_slice(payload);
    wire
}
