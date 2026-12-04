//! `COST` (`0x0D`): one `u64` of CPU per send, strictly decoded (ADR-0018,
//! point 7). A short or long payload is a framing error, never a silent
//! truncation.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use blastit_frame::{Decoder, Frame, Limits, TypeCode, encode};

/// A frame with `payload` as its body, built by hand so its length can be wrong.
fn frame_with_payload(payload: &[u8]) -> Vec<u8> {
    let mut wire = Vec::new();
    let length = u32::try_from(5 + payload.len()).expect("a small payload");
    wire.extend_from_slice(&length.to_le_bytes());
    wire.push(TypeCode::Cost.code());
    wire.extend_from_slice(&9u32.to_le_bytes());
    wire.extend_from_slice(payload);
    wire
}

#[test]
fn cost_round_trips_on_its_stream() {
    let mut wire = Vec::new();
    encode(&Frame::Cost { cpu_ns: 30_000_000 }, 9, &mut wire).expect("encodes");
    assert_eq!(wire[4], 0x0D, "COST is type 0x0D on the wire");

    let mut decoder = Decoder::new(Limits::default());
    decoder.push(&wire);
    assert_eq!(
        decoder.next_frame().expect("decodes"),
        Some((9, Frame::Cost { cpu_ns: 30_000_000 }))
    );
    assert_eq!(decoder.next_frame().expect("no more frames"), None);
}

#[test]
fn a_short_cost_payload_is_refused() {
    let mut decoder = Decoder::new(Limits::default());
    decoder.push(&frame_with_payload(&[0u8; 7]));
    assert!(decoder.next_frame().is_err(), "a 7-byte COST was accepted");
}

#[test]
fn a_long_cost_payload_is_refused() {
    let mut decoder = Decoder::new(Limits::default());
    decoder.push(&frame_with_payload(&[0u8; 9]));
    assert!(decoder.next_frame().is_err(), "a 9-byte COST was accepted");
}
