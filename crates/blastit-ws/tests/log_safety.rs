//! Log safety: no event and no decoder prints a payload or a reason byte in its debug
//! form. One table covers all five `Event` variants, and the decoder holding a
//! partial message.

mod common;

use blastit_ws::{Decoder, Event, Limits, OP_TEXT, Role};
use common::raw;

const SECRET: &str = "hunter2-secret";

#[test]
fn no_event_variant_prints_its_payload_or_its_reason() {
    let bytes = SECRET.as_bytes().to_vec();
    let table = [
        ("text", Event::Text(SECRET.to_owned()), "Text(14 bytes)"),
        ("binary", Event::Binary(bytes.clone()), "Binary(14 bytes)"),
        ("ping", Event::Ping(bytes.clone()), "Ping(14 bytes)"),
        ("pong", Event::Pong(bytes), "Pong(14 bytes)"),
        (
            "close",
            Event::Close {
                code: Some(1000),
                reason: SECRET.to_owned(),
            },
            "Close { code: Some(1000), reason: 14 bytes }",
        ),
    ];
    for (name, event, shape) in table {
        let shown = format!("{event:?}");
        assert!(!shown.contains("hunter2"), "{name}: {shown}");
        assert_eq!(shown, shape, "{name} prints its length only");
    }
}

#[test]
fn a_decoder_holding_a_partial_message_prints_no_payload() {
    let mut decoder = Decoder::new(Role::Client, Limits::default());
    decoder.push(&raw(OP_TEXT, true, SECRET.as_bytes()));
    assert_eq!(decoder.next_event(), Ok(None));
    let shown = format!("{decoder:?}");
    assert!(!shown.contains("hunter2"), "{shown}");
    assert!(shown.contains("in_message: true"), "{shown}");
}
