//! Real frames for messages: fragments reassembling, the UTF-8 rule across fragments,
//! the frame and message limits, control frames around a fragmented message, and the
//! server profile's refusals (TESTING_PLAN §7).

mod common;

use blastit_ws::{
    Cause, Decoder, Error, Event, Limits, OP_BINARY, OP_CONTINUATION, OP_PING, OP_PONG, OP_TEXT,
    Role, encode_frame,
};
use common::{MASK, assert_refused, raw, read_all, read_with, refusal};

const FIN: u8 = 0x80;

#[test]
fn fragments_reassemble_into_one_text_message() -> Result<(), Error> {
    let wire = [
        raw(OP_TEXT, true, b"hel"),
        raw(FIN | OP_CONTINUATION, true, b"lo"),
    ]
    .concat();
    assert_eq!(
        read_all(Role::Client, &wire)?,
        vec![Event::Text("hello".to_owned())]
    );
    Ok(())
}

#[test]
fn a_multi_byte_character_split_across_fragments_reassembles() -> Result<(), Error> {
    // "aé日": one, two and three bytes, cut inside the second and the third character.
    let text = "aé日";
    let bytes = text.as_bytes();
    let wire = [
        raw(OP_TEXT, true, &bytes[..2]),
        raw(OP_CONTINUATION, true, &bytes[2..4]),
        raw(FIN | OP_CONTINUATION, true, &bytes[4..]),
    ]
    .concat();
    assert_eq!(
        read_all(Role::Client, &wire)?,
        vec![Event::Text(text.to_owned())]
    );
    Ok(())
}

#[test]
fn a_multi_byte_text_in_single_byte_fragments_reassembles() -> Result<(), Error> {
    let text = "日本語";
    let bytes = text.as_bytes();
    let mut wire = Vec::new();
    for (at, byte) in bytes.iter().enumerate() {
        let last = at + 1 == bytes.len();
        let first = if at == 0 { OP_TEXT } else { OP_CONTINUATION };
        let first = if last { FIN | first } else { first };
        wire.extend(raw(first, true, &[*byte]));
    }
    assert_eq!(
        read_all(Role::Client, &wire)?,
        vec![Event::Text(text.to_owned())]
    );
    Ok(())
}

#[test]
fn text_that_ends_inside_a_character_is_refused_1007() {
    let wire = [
        raw(OP_TEXT, true, &[0xE6]),
        raw(FIN | OP_CONTINUATION, true, &[0x97]),
    ]
    .concat();
    assert_refused(Role::Client, &wire, Cause::InvalidUtf8Text);
}

#[test]
fn text_that_is_not_utf8_in_one_frame_is_refused_1007_in_both_roles() {
    for role in [Role::Server, Role::Client] {
        let mask = (role == Role::Client).then_some(MASK);
        let wire = encode_frame(OP_TEXT, &[0xFF, 0xFE], mask);
        assert_refused(role, &wire, Cause::InvalidUtf8Text);
    }
}

#[test]
fn a_bad_byte_in_a_fragment_is_refused_before_the_message_ends() {
    // The first fragment alone is enough: the decoder does not wait for the rest.
    let mut decoder = Decoder::new(Role::Client, Limits::default());
    decoder.push(&raw(OP_TEXT, true, &[b'a', 0xFF]));
    assert_eq!(
        decoder.next_event(),
        Err(Error::Refused(Cause::InvalidUtf8Text))
    );
}

#[test]
fn a_bad_byte_in_a_later_fragment_is_refused_when_it_arrives() {
    // `E6` may begin a character the next fragment completes, but `41` cannot follow it.
    let wire = [
        raw(OP_TEXT, true, &[b'a', 0xE6]),
        raw(FIN | OP_CONTINUATION, true, &[0x41]),
    ]
    .concat();
    assert_refused(Role::Client, &wire, Cause::InvalidUtf8Text);
}

#[test]
fn a_ping_between_fragments_is_an_event_and_the_message_completes() -> Result<(), Error> {
    let wire = [
        raw(OP_TEXT, true, b"ab"),
        raw(FIN | OP_PING, true, b"p"),
        raw(OP_CONTINUATION, true, b"cd"),
        raw(FIN | OP_CONTINUATION, true, b"e"),
    ]
    .concat();
    assert_eq!(
        read_all(Role::Client, &wire)?,
        vec![Event::Ping(b"p".to_vec()), Event::Text("abcde".to_owned())]
    );
    Ok(())
}

#[test]
fn a_pong_is_an_event_in_both_roles() -> Result<(), Error> {
    assert_eq!(
        read_all(Role::Client, &encode_frame(OP_PONG, b"p", Some(MASK)))?,
        vec![Event::Pong(b"p".to_vec())]
    );
    assert_eq!(
        read_all(Role::Server, &encode_frame(OP_PONG, b"", None))?,
        vec![Event::Pong(Vec::new())]
    );
    Ok(())
}

#[test]
fn a_control_frame_over_125_bytes_is_refused_1002_and_125_is_read() -> Result<(), Error> {
    let long = vec![7_u8; 126];
    let ok = vec![7_u8; 125];
    assert_refused(
        Role::Client,
        &encode_frame(OP_PING, &long, Some(MASK)),
        Cause::ControlTooLong,
    );
    assert_refused(
        Role::Server,
        &encode_frame(OP_PONG, &long, None),
        Cause::ControlTooLong,
    );
    assert_eq!(
        read_all(Role::Client, &encode_frame(OP_PING, &ok, Some(MASK)))?,
        vec![Event::Ping(ok)]
    );
    Ok(())
}

#[test]
fn a_control_frame_over_the_limit_is_refused_1009_in_both_roles() {
    // A 4-byte limit admits a 4-byte pong, and refuses a 5-byte ping and pong alike.
    let mut client = Decoder::new(Role::Client, Limits::new(4));
    client.push(&encode_frame(OP_PING, b"12345", Some(MASK)));
    assert_eq!(
        client.next_event(),
        Err(Error::TooLarge {
            declared: 5,
            limit: 4
        })
    );
    let mut server = Decoder::new(Role::Server, Limits::new(4));
    server.push(&encode_frame(OP_PONG, b"12345", None));
    assert_eq!(
        server.next_event(),
        Err(Error::TooLarge {
            declared: 5,
            limit: 4
        })
    );
    assert_eq!(
        read_with(
            Decoder::new(Role::Server, Limits::new(4)),
            &encode_frame(OP_PONG, b"1234", None)
        ),
        Ok(vec![Event::Pong(b"1234".to_vec())])
    );
}

#[test]
fn a_fragmented_control_frame_is_refused_1002() {
    assert_refused(
        Role::Client,
        &raw(OP_PING, true, b"p"),
        Cause::ControlFragmented,
    );
    assert_refused(
        Role::Server,
        &raw(OP_PONG, false, b"p"),
        Cause::ControlFragmented,
    );
}

#[test]
fn a_message_whose_fragments_fit_the_limit_is_read() -> Result<(), Error> {
    let wire = [
        raw(OP_TEXT, true, b"12345"),
        raw(FIN | OP_CONTINUATION, true, b"67890"),
    ]
    .concat();
    assert_eq!(
        read_with(Decoder::new(Role::Client, Limits::new(10)), &wire)?,
        vec![Event::Text("1234567890".to_owned())]
    );
    Ok(())
}

#[test]
fn a_message_whose_fragments_sum_over_the_limit_is_1009() {
    let wire = [
        raw(OP_TEXT, true, b"123456"),
        raw(FIN | OP_CONTINUATION, true, b"7890ab"),
    ]
    .concat();
    let err = read_with(Decoder::new(Role::Client, Limits::new(10)), &wire).err();
    assert_eq!(
        err,
        Some(Error::TooLarge {
            declared: 12,
            limit: 10
        })
    );
    assert_eq!(err.map(|e| e.code()), Some(1009));
}

#[test]
fn a_frame_over_the_limit_is_refused_from_its_header_alone() {
    // 1024 bytes declared, and no payload has arrived.
    let mut decoder = Decoder::new(Role::Server, Limits::new(10));
    decoder.push(&[0x82, 126, 0x04, 0x00]);
    assert_eq!(
        decoder.next_event(),
        Err(Error::TooLarge {
            declared: 1024,
            limit: 10
        })
    );
}

#[test]
fn the_server_profile_refuses_continuation_and_fragments_with_1003() {
    assert_refused(
        Role::Server,
        &encode_frame(OP_CONTINUATION, b"x", None),
        Cause::Continuation,
    );
    assert_refused(Role::Server, &raw(OP_TEXT, false, b"x"), Cause::Fragmented);
    assert_refused(
        Role::Server,
        &raw(OP_BINARY, false, b"x"),
        Cause::Fragmented,
    );
    assert_eq!(
        refusal(Role::Server, &encode_frame(OP_CONTINUATION, b"x", None)).map(|e| e.code()),
        Some(1003)
    );
}

#[test]
fn the_server_profile_reads_a_ping_like_any_control_frame() -> Result<(), Error> {
    // A ping is an event in the server profile, so the caller can answer it. A
    // fragmented one, or one over 125 bytes, is a malformed control frame: 1002.
    assert_eq!(
        read_all(Role::Server, &encode_frame(OP_PING, b"", None))?,
        vec![Event::Ping(Vec::new())]
    );
    let full = vec![7_u8; 125];
    assert_eq!(
        read_all(Role::Server, &encode_frame(OP_PING, &full, None))?,
        vec![Event::Ping(full)]
    );
    assert_refused(
        Role::Server,
        &raw(OP_PING, false, b"p"),
        Cause::ControlFragmented,
    );
    assert_refused(
        Role::Server,
        &encode_frame(OP_PING, &[7_u8; 126], None),
        Cause::ControlTooLong,
    );
    assert_eq!(
        refusal(Role::Server, &raw(OP_PING, false, b"p")).map(|e| e.code()),
        Some(1002)
    );
    Ok(())
}

#[test]
fn a_continuation_with_no_message_or_a_new_message_mid_fragment_is_1002() {
    assert_refused(
        Role::Client,
        &raw(FIN | OP_CONTINUATION, true, b"x"),
        Cause::ContinuationWithoutStart,
    );
    let mid = [raw(OP_TEXT, true, b"a"), raw(FIN | OP_BINARY, true, b"b")].concat();
    assert_refused(Role::Client, &mid, Cause::MessageStartedInside);
}
