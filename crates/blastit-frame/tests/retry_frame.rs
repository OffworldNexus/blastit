//! #545: the two messages a reload hands work back with. `RETRY` (scheduler to
//! http) carries the wait a request has left; `RELOAD_DRAIN` (init to scheduler)
//! is a drain that is not a shutdown. Both must survive the codec unchanged.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use blastit_frame::{Ctl, Decoder, Frame, Limits, TypeCode};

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
fn retry_keeps_the_wait_it_was_given_on_its_stream() {
    let retry = Frame::Retry { wait_ms: 1_500 };
    assert_eq!(round_trip(&retry, 7), (7, retry));
}

#[test]
fn a_reload_drain_is_a_ctl_message_and_is_not_the_shutdown_drain() {
    assert_eq!(
        round_trip(&Frame::Ctl(Ctl::ReloadDrain), 0),
        (0, Frame::Ctl(Ctl::ReloadDrain))
    );
    assert_eq!(TypeCode::ReloadDrain.code(), 0x46);
    assert!(TypeCode::ReloadDrain.is_ctl());
    assert!(!TypeCode::Retry.is_ctl());
    assert_ne!(Ctl::ReloadDrain.code(), Ctl::Drain.code());
}
