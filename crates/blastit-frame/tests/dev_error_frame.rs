//! #643: the two messages a broken save sends the scheduler. `DEV_ERROR` carries the
//! sentence a `500` page names (empty for a plain `500`); `DEV_OK` clears it. Both are
//! `ctl.chan` messages, survive the codec unchanged, and refuse any stream id.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use blastit_frame::{Ctl, Decoder, Frame, Limits};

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
fn dev_error_keeps_the_sentence_it_names() {
    let sentence = "Node entry \"/app/server.mjs\": SyntaxError: Unexpected token ','";
    let frame = Frame::Ctl(Ctl::DevError {
        detail: sentence.to_owned(),
    });
    assert_eq!(round_trip(&frame, 0), (0, frame.clone()));
}

#[test]
fn dev_error_with_an_empty_detail_is_still_a_ctl_message() {
    let frame = Frame::Ctl(Ctl::DevError {
        detail: String::new(),
    });
    assert_eq!(round_trip(&frame, 0), (0, frame.clone()));
}

#[test]
fn dev_ok_is_an_empty_ctl_message() {
    assert_eq!(
        round_trip(&Frame::Ctl(Ctl::DevOk), 0),
        (0, Frame::Ctl(Ctl::DevOk))
    );
}

#[test]
fn a_ctl_message_on_a_stream_id_is_refused() {
    let mut wire = Vec::new();
    let refused = Limits::default().encode(&Frame::Ctl(Ctl::DevOk), 7, &mut wire);
    assert!(refused.is_err(), "DEV_OK carries no stream id");
}
