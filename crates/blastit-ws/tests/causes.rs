//! One table over every refusal: each cause has a non-empty, distinct text, and the
//! close code RFC 6455 gives it. The `listed` match has no wildcard, so a new `Cause`
//! fails to compile until it is listed in `CAUSES`.

use std::collections::HashSet;

use blastit_ws::{
    CLOSE_INVALID_DATA, CLOSE_PROTOCOL_ERROR, CLOSE_TOO_BIG, CLOSE_UNSUPPORTED, Cause, Error,
};

const CAUSES: &[(Cause, u16)] = &[
    (Cause::ReservedBits, CLOSE_PROTOCOL_ERROR),
    (Cause::ReservedOpcode, CLOSE_PROTOCOL_ERROR),
    (Cause::MaskedServerFrame, CLOSE_PROTOCOL_ERROR),
    (Cause::UnmaskedClientFrame, CLOSE_PROTOCOL_ERROR),
    (Cause::LengthTopBit, CLOSE_PROTOCOL_ERROR),
    (Cause::NonMinimalLength, CLOSE_PROTOCOL_ERROR),
    (Cause::ContinuationWithoutStart, CLOSE_PROTOCOL_ERROR),
    (Cause::MessageStartedInside, CLOSE_PROTOCOL_ERROR),
    (Cause::ControlFragmented, CLOSE_PROTOCOL_ERROR),
    (Cause::ControlTooLong, CLOSE_PROTOCOL_ERROR),
    (Cause::CloseOneByte, CLOSE_PROTOCOL_ERROR),
    (Cause::CloseCode, CLOSE_PROTOCOL_ERROR),
    (Cause::Ping, CLOSE_UNSUPPORTED),
    (Cause::Continuation, CLOSE_UNSUPPORTED),
    (Cause::Fragmented, CLOSE_UNSUPPORTED),
    (Cause::InvalidUtf8Text, CLOSE_INVALID_DATA),
    (Cause::InvalidUtf8Reason, CLOSE_INVALID_DATA),
];

/// True for every cause. Its match has no wildcard: a variant missing from it does
/// not compile, so the table cannot fall behind the enum.
fn listed(cause: Cause) -> bool {
    match cause {
        Cause::ReservedBits
        | Cause::ReservedOpcode
        | Cause::MaskedServerFrame
        | Cause::UnmaskedClientFrame
        | Cause::LengthTopBit
        | Cause::NonMinimalLength
        | Cause::ContinuationWithoutStart
        | Cause::MessageStartedInside
        | Cause::ControlFragmented
        | Cause::ControlTooLong
        | Cause::CloseOneByte
        | Cause::CloseCode
        | Cause::Ping
        | Cause::Continuation
        | Cause::Fragmented
        | Cause::InvalidUtf8Text
        | Cause::InvalidUtf8Reason => true,
    }
}

#[test]
fn every_cause_has_a_distinct_text_and_the_code_rfc_6455_gives_it() {
    let mut texts = HashSet::new();
    for &(cause, code) in CAUSES {
        assert!(listed(cause));
        assert!(!cause.text().is_empty(), "{cause:?} has no text");
        assert!(texts.insert(cause.text()), "{cause:?} repeats a text");
        assert_eq!(cause.code(), code, "{cause:?}");
        assert_eq!(Error::Refused(cause).code(), code, "{cause:?}");
    }
    assert_eq!(texts.len(), CAUSES.len());
}

#[test]
fn a_too_large_frame_is_1009() {
    assert_eq!(
        Error::TooLarge {
            declared: 1,
            limit: 0
        }
        .code(),
        CLOSE_TOO_BIG
    );
}
