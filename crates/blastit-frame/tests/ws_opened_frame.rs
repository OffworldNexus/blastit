//! `WS_OPENED` (ADR-0018 point 8): the frame `http` sends once the client has its
//! `101`. It carries no payload, it keeps its stream, and the code after it stays
//! unknown, so a build that does not know `WS_OPENED` refuses it rather than
//! guessing.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use blastit_frame::{Decoder, Frame, FrameError, Limits, TypeCode};

/// `frame` on `id`, encoded and decoded again.
fn round_trip(frame: &Frame, id: u32) -> (u32, Frame) {
    let mut wire = Vec::new();
    Limits::default()
        .encode(frame, id, &mut wire)
        .expect("encode");
    let mut decoder = Decoder::new(Limits::default());
    decoder.push(&wire);
    decoder
        .next_frame()
        .expect("decode")
        .expect("one whole frame")
}

#[test]
fn ws_opened_is_code_0x14_and_round_trips_on_its_stream() {
    assert_eq!(TypeCode::WsOpened.code(), 0x14);
    assert_eq!(TypeCode::WsOpened.name(), "WS_OPENED");
    assert_eq!(round_trip(&Frame::WsOpened, 9), (9, Frame::WsOpened));
}

#[test]
fn ws_opened_is_not_a_control_message() {
    assert!(!TypeCode::WsOpened.is_ctl());
    assert!(!Frame::WsOpened.requires_zero_id());
}

#[test]
fn the_code_after_ws_opened_is_still_unknown() {
    assert_eq!(
        TypeCode::from_code(0x15),
        Err(FrameError::UnknownType { ty: 0x15 })
    );
}
