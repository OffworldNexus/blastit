//! The decoder is sans-IO: the same bytes give the same events in any chunking, a
//! failed decoder stays failed, and its debug output never shows a payload
//! (TESTING_PLAN §7).

mod common;

use blastit_ws::{
    Cause, Decoder, Error, Event, Limits, OP_BINARY, OP_CLOSE, OP_CONTINUATION, OP_PING, OP_PONG,
    OP_TEXT, Role, encode_frame,
};
use common::{MASK, raw, read_all};

const FIN: u8 = 0x80;

/// Feeds `wire` one byte at a time, and drains the decoder after each byte.
fn feed_bytewise(role: Role, wire: &[u8]) -> Result<Vec<Event>, Error> {
    let mut decoder = Decoder::new(role, Limits::default());
    let mut events = Vec::new();
    for byte in wire {
        decoder.push(&[*byte]);
        while let Some(event) = decoder.next_event()? {
            events.push(event);
        }
    }
    Ok(events)
}

#[test]
fn byte_at_a_time_gives_the_same_events_as_one_chunk_for_a_client() -> Result<(), Error> {
    let wire = [
        raw(OP_TEXT, true, b"ab"),
        raw(FIN | OP_PING, true, b"p"),
        raw(OP_CONTINUATION, true, b"cd"),
        raw(FIN | OP_CONTINUATION, true, b"e"),
        encode_frame(OP_PONG, b"", Some(MASK)),
        encode_frame(OP_BINARY, &[1, 2, 3], Some(MASK)),
        encode_frame(OP_CLOSE, b"\x03\xe8bye", Some(MASK)),
    ]
    .concat();
    let expected = vec![
        Event::Ping(b"p".to_vec()),
        Event::Text("abcde".to_owned()),
        Event::Pong(Vec::new()),
        Event::Binary(vec![1, 2, 3]),
        Event::Close {
            code: Some(1000),
            reason: "bye".to_owned(),
        },
    ];
    assert_eq!(read_all(Role::Client, &wire)?, expected);
    assert_eq!(feed_bytewise(Role::Client, &wire)?, expected);
    Ok(())
}

#[test]
fn byte_at_a_time_gives_the_same_events_as_one_chunk_for_a_server() -> Result<(), Error> {
    let wire = [
        encode_frame(OP_TEXT, b"hi", None),
        encode_frame(OP_BINARY, &[9, 8], None),
        encode_frame(OP_CLOSE, &1001_u16.to_be_bytes(), None),
    ]
    .concat();
    let expected = vec![
        Event::Text("hi".to_owned()),
        Event::Binary(vec![9, 8]),
        Event::Close {
            code: Some(1001),
            reason: String::new(),
        },
    ];
    assert_eq!(read_all(Role::Server, &wire)?, expected);
    assert_eq!(feed_bytewise(Role::Server, &wire)?, expected);
    Ok(())
}

#[test]
fn a_decoder_that_has_failed_stays_failed() -> Result<(), Error> {
    let mut decoder = Decoder::new(Role::Server, Limits::default());
    decoder.push(&encode_frame(OP_TEXT, b"x", None));
    // A masked frame from a server: refused.
    decoder.push(&encode_frame(OP_TEXT, b"y", Some(MASK)));
    assert_eq!(decoder.next_event()?, Some(Event::Text("x".to_owned())));
    let failed: Result<Option<Event>, Error> = Err(Error::Refused(Cause::MaskedServerFrame));
    assert_eq!(decoder.next_event(), failed);
    assert_eq!(decoder.next_event(), failed);
    decoder.push(&encode_frame(OP_TEXT, b"z", None));
    assert_eq!(
        decoder.next_event(),
        failed,
        "bytes pushed after a refusal are not read"
    );
    Ok(())
}

#[test]
fn debug_output_names_lengths_and_never_a_payload() -> Result<(), Error> {
    let mut decoder = Decoder::new(Role::Client, Limits::default());
    decoder.push(&encode_frame(OP_TEXT, b"hunter2-secret", Some(MASK)));
    decoder.push(&raw(OP_TEXT, true, b"hunter2-partial"));
    let event = decoder.next_event()?;
    let shown = format!("{decoder:?} {event:?}");
    assert!(!shown.contains("hunter2"), "{shown}");
    assert!(shown.contains("14 bytes"), "{shown}");
    Ok(())
}
