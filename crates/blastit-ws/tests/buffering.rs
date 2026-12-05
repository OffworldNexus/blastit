//! The decoder reads in linear time and holds back at most one partial frame. These
//! are structural checks on what the decoder keeps, not timings: a burst of frames in
//! one push comes out in order, and nothing stays buffered once it is read.

mod common;

use blastit_ws::{Decoder, Error, Event, Limits, OP_PING, Role, encode_frame};
use common::{MASK, drain};

/// A masked ping with a 2-byte payload is 2 header bytes, a 4-byte mask and 2 bytes.
const TINY_PING: usize = 8;

#[test]
fn ten_thousand_pings_in_one_push_decode_in_order_and_leave_nothing_buffered() -> Result<(), Error>
{
    let mut wire = Vec::new();
    let mut expected = Vec::new();
    for i in 0..10_000_u32 {
        let payload = [(i >> 8) as u8, i as u8];
        wire.extend(encode_frame(OP_PING, &payload, Some(MASK)));
        expected.push(Event::Ping(payload.to_vec()));
    }
    let mut decoder = Decoder::new(Role::Client, Limits::default());
    decoder.push(&wire);
    assert_eq!(drain(&mut decoder)?, expected);
    assert_eq!(
        decoder.buffered(),
        0,
        "every frame is read, so none is held"
    );
    Ok(())
}

#[test]
fn byte_at_a_time_never_holds_more_than_one_tiny_frame() -> Result<(), Error> {
    let wire: Vec<u8> = (0..10_000)
        .flat_map(|_| encode_frame(OP_PING, b"ab", Some(MASK)))
        .collect();
    let mut decoder = Decoder::new(Role::Client, Limits::default());
    let mut read = 0_usize;
    for byte in &wire {
        decoder.push(&[*byte]);
        while let Some(event) = decoder.next_event()? {
            let Event::Ping(payload) = event else {
                panic!("only pings were sent");
            };
            assert_eq!(payload, b"ab".to_vec());
            read += 1;
        }
        assert!(
            decoder.buffered() <= TINY_PING,
            "held {} bytes",
            decoder.buffered()
        );
    }
    assert_eq!(read, 10_000);
    assert_eq!(decoder.buffered(), 0);
    Ok(())
}
