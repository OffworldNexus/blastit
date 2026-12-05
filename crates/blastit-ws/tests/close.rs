//! Close frames: the status code table, the reason's size and UTF-8, and the one-byte
//! and the empty close (RFC 6455 §5.5.1, §7.4). This is the HTTP framing surface
//! (TESTING_PLAN §7).

mod common;

use blastit_ws::{
    Cause, Error, Event, OP_CLOSE, Role, WS_CLOSE_REASON_MAX, encode_frame, is_valid_close_code,
};
use common::{assert_refused, frame_for, read_all};

const ROLES: [Role; 2] = [Role::Server, Role::Client];

/// The codes a close frame may carry (RFC 6455 §7.4.1, §7.4.2): the `1012` to `1014`
/// service codes the scheduler sends included.
const WIRE_CODES: &[u16] = &[
    1000, 1001, 1002, 1003, 1007, 1008, 1009, 1010, 1011, 1012, 1013, 1014, 3000, 4999,
];

/// The codes a close frame never carries: the local-only ones, the undefined ones,
/// and the codes below `1000` and from `5000` up.
const REFUSED_CODES: &[u16] = &[0, 1, 999, 1004, 1005, 1006, 1015, 1016, 2999, 5000, 65_535];

#[test]
fn the_close_code_table_carries_the_wire_codes_and_refuses_the_rest() -> Result<(), Error> {
    for &code in WIRE_CODES {
        assert!(is_valid_close_code(code), "{code} is a wire code");
        for role in ROLES {
            let wire = frame_for(role, OP_CLOSE, &code.to_be_bytes());
            assert_eq!(
                read_all(role, &wire)?,
                vec![Event::Close {
                    code: Some(code),
                    reason: String::new()
                }],
                "{role:?} close {code}"
            );
        }
    }
    for &code in REFUSED_CODES {
        assert!(!is_valid_close_code(code), "{code} is not a wire code");
        for role in ROLES {
            let wire = frame_for(role, OP_CLOSE, &code.to_be_bytes());
            assert_refused(role, &wire, Cause::CloseCode);
        }
    }
    Ok(())
}

#[test]
fn the_reason_limit_is_123_bytes() -> Result<(), Error> {
    assert_eq!(WS_CLOSE_REASON_MAX, 123);
    let mut payload = 1000_u16.to_be_bytes().to_vec();
    payload.extend_from_slice(&[b'r'; 123]);
    for role in ROLES {
        assert_eq!(
            read_all(role, &frame_for(role, OP_CLOSE, &payload))?,
            vec![Event::Close {
                code: Some(1000),
                reason: "r".repeat(WS_CLOSE_REASON_MAX)
            }],
            "{role:?}"
        );
    }
    let mut long = 1000_u16.to_be_bytes().to_vec();
    long.extend_from_slice(&[b'r'; 124]);
    assert_refused(
        Role::Client,
        &frame_for(Role::Client, OP_CLOSE, &long),
        Cause::ControlTooLong,
    );
    Ok(())
}

#[test]
fn a_one_byte_close_is_refused_1002() {
    assert_refused(
        Role::Server,
        &encode_frame(OP_CLOSE, &[0x03], None),
        Cause::CloseOneByte,
    );
}

#[test]
fn an_empty_close_carries_no_status() -> Result<(), Error> {
    for role in ROLES {
        assert_eq!(
            read_all(role, &frame_for(role, OP_CLOSE, b""))?,
            vec![Event::Close {
                code: None,
                reason: String::new()
            }],
            "{role:?}"
        );
    }
    Ok(())
}

#[test]
fn a_close_reason_of_utf8_is_read_and_one_that_is_not_is_refused_1007() -> Result<(), Error> {
    let mut good = 1000_u16.to_be_bytes().to_vec();
    good.extend_from_slice("日本".as_bytes());
    assert_eq!(
        read_all(Role::Client, &frame_for(Role::Client, OP_CLOSE, &good))?,
        vec![Event::Close {
            code: Some(1000),
            reason: "日本".to_owned()
        }]
    );
    let mut bad = 1000_u16.to_be_bytes().to_vec();
    bad.push(0xFF);
    assert_refused(
        Role::Client,
        &frame_for(Role::Client, OP_CLOSE, &bad),
        Cause::InvalidUtf8Reason,
    );
    Ok(())
}
