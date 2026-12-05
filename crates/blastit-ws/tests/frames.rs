//! Real RFC 6455 frame bytes in both roles: the three length encodings, masking,
//! reserved bits and opcodes, the refusals a header alone settles, and the lengths
//! that are not in their shortest form. This is the HTTP framing surface
//! (TESTING_PLAN §7).

mod common;

use blastit_ws::{Cause, Decoder, Error, Event, Limits, OP_BINARY, OP_TEXT, Role, encode_frame};
use common::{MASK, assert_refused, frame_for, raw, read_all, refusal};

const ROLES: [Role; 2] = [Role::Server, Role::Client];

#[test]
fn a_client_frame_is_masked_and_a_server_frame_is_not() {
    assert_eq!(
        encode_frame(OP_TEXT, b"hi", None),
        vec![0x81, 0x02, b'h', b'i']
    );
    assert_eq!(
        encode_frame(OP_TEXT, b"hi", Some([1, 2, 3, 4])),
        vec![0x81, 0x82, 1, 2, 3, 4, b'h' ^ 1, b'i' ^ 2]
    );
}

#[test]
fn every_length_encoding_round_trips_in_both_roles() -> Result<(), Error> {
    for size in [0_usize, 125, 126, 65_535, 65_536] {
        let payload = vec![b'z'; size];
        for role in ROLES {
            let wire = frame_for(role, OP_BINARY, &payload);
            assert_eq!(
                read_all(role, &wire)?,
                vec![Event::Binary(payload.clone())],
                "{role:?} at {size} bytes"
            );
        }
    }
    Ok(())
}

#[test]
fn a_header_or_payload_that_is_still_arriving_waits() -> Result<(), Error> {
    for role in ROLES {
        let wire = frame_for(role, OP_TEXT, b"hello");
        for cut in 0..wire.len() {
            let mut decoder = Decoder::new(role, Limits::default());
            decoder.push(&wire[..cut]);
            assert_eq!(decoder.next_event()?, None, "{role:?} cut at {cut}");
        }
    }
    Ok(())
}

#[test]
fn a_64_bit_length_with_its_top_bit_set_is_refused_1002() {
    let server = [0x82, 127, 0x80, 0, 0, 0, 0, 0, 0, 0];
    let client = [0x82, 127 | 0x80, 0x80, 0, 0, 0, 0, 0, 0, 0];
    assert_refused(Role::Server, &server, Cause::LengthTopBit);
    assert_refused(Role::Client, &client, Cause::LengthTopBit);
}

#[test]
fn a_length_that_is_not_in_its_shortest_form_is_refused_1002_in_both_roles() {
    // `126` announcing 5 and 125, and `127` announcing 300 and 65535: each has a
    // shorter encoding, so each is refused at its header.
    let cases: [(&str, Vec<u8>); 4] = [
        ("126 for 5", vec![0x82, 126, 0x00, 0x05]),
        ("126 for 125", vec![0x82, 126, 0x00, 125]),
        ("127 for 300", vec![0x82, 127, 0, 0, 0, 0, 0, 0, 0x01, 0x2c]),
        (
            "127 for 65535",
            vec![0x82, 127, 0, 0, 0, 0, 0, 0, 0xFF, 0xFF],
        ),
    ];
    for (name, header) in cases {
        for role in ROLES {
            let mut wire = header.clone();
            if role == Role::Client {
                wire[1] |= 0x80;
                wire.extend_from_slice(&MASK);
            }
            wire.extend_from_slice(&[0_u8; 300]);
            assert_refused(role, &wire, Cause::NonMinimalLength);
            assert_eq!(
                refusal(role, &wire).map(|err| err.code()),
                Some(1002),
                "{name} in {role:?}"
            );
        }
    }
}

#[test]
fn the_shortest_forms_at_the_boundaries_are_read() -> Result<(), Error> {
    // 126 is the first length that needs the 16-bit field; 65536 the first for 64-bit.
    for (size, code) in [(126_usize, 126_u8), (65_535, 126), (65_536, 127)] {
        let payload = vec![b'b'; size];
        for role in ROLES {
            let wire = frame_for(role, OP_BINARY, &payload);
            assert_eq!(wire[1] & 0x7F, code, "{size} bytes");
            assert_eq!(read_all(role, &wire)?, vec![Event::Binary(payload.clone())]);
        }
    }
    Ok(())
}

#[test]
fn a_masked_server_frame_and_an_unmasked_client_frame_are_1002() {
    assert_refused(
        Role::Server,
        &encode_frame(OP_TEXT, b"x", Some(MASK)),
        Cause::MaskedServerFrame,
    );
    assert_refused(
        Role::Client,
        &encode_frame(OP_TEXT, b"x", None),
        Cause::UnmaskedClientFrame,
    );
}

#[test]
fn every_reserved_bit_is_refused_1002_in_both_roles() {
    for bit in [0x40_u8, 0x20, 0x10] {
        for role in ROLES {
            let wire = raw(0x80 | bit | OP_TEXT, role == Role::Client, b"x");
            assert_refused(role, &wire, Cause::ReservedBits);
        }
    }
}

#[test]
fn every_reserved_opcode_is_refused_1002_in_both_roles() {
    for opcode in [0x3_u8, 0x4, 0x5, 0x6, 0x7, 0xB, 0xC, 0xD, 0xE, 0xF] {
        for role in ROLES {
            let wire = raw(0x80 | opcode, role == Role::Client, b"");
            assert_refused(role, &wire, Cause::ReservedOpcode);
        }
    }
}

#[test]
fn a_refused_code_is_the_one_rfc_6455_names() {
    assert_eq!(
        refusal(Role::Server, &raw(0x80 | 0x3, false, b"")).map(|err| err.code()),
        Some(1002)
    );
    assert_eq!(
        refusal(Role::Server, &raw(OP_TEXT, false, b"x")).map(|err| err.code()),
        Some(1003)
    );
}

#[test]
fn a_truncated_mask_key_waits_for_the_rest_of_the_header() -> Result<(), Error> {
    let wire = frame_for(Role::Client, OP_TEXT, b"ok");
    let mut decoder = Decoder::new(Role::Client, Limits::default());
    decoder.push(&wire[..3]);
    assert_eq!(decoder.next_event()?, None);
    decoder.push(&wire[3..]);
    assert_eq!(decoder.next_event()?, Some(Event::Text("ok".to_owned())));
    Ok(())
}

#[test]
fn the_server_frame_bytes_are_the_ones_ws_expects() -> Result<(), Error> {
    let wire = [0x81, 0x05, b'h', b'e', b'l', b'l', b'o'];
    assert_eq!(
        read_all(Role::Server, &wire)?,
        vec![Event::Text("hello".to_owned())]
    );
    Ok(())
}
