//! The websocket frames of `view.chan` (ADR-0018 point 8): `WS_CONNECT`
//! `0x0E`, `WS_ACCEPT` `0x0F`, `WS_RECV` `0x10`, `WS_SEND` `0x11` and
//! `WS_DISCONNECT` `0x12`. Each one round-trips on its stream, and every shape
//! a view or a stale scheduler could put on the wire is refused, never believed:
//! truncated, oversized, a bad kind, a close code the wire does not carry, a
//! reason past 123 bytes, text that is not UTF-8, a subprotocol with a line
//! break, and a header `http` writes itself. Each refusal is asserted as its
//! specific error, so a refusal for the wrong reason fails the test.

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[allow(dead_code)]
mod common;

use blastit_frame::{
    Decoder, Frame, FrameError, Limits, ReqHead, Scheme, TypeCode, WS_CLOSE_REASON_MAX, WsMessage,
    WsOutput, encode, is_wire_close_code,
};
use common::frame_with_payload;

/// Encode `frame` on stream `id` with the default limits.
fn wire(frame: &Frame, id: u32) -> Vec<u8> {
    let mut out = Vec::new();
    encode(frame, id, &mut out).expect("encodes");
    out
}

/// Decode the first frame of `bytes` with the default limits.
fn decode(bytes: &[u8]) -> Result<Option<(u32, Frame)>, FrameError> {
    let mut decoder = Decoder::new(Limits::default());
    decoder.push(bytes);
    decoder.next_frame()
}

/// A `kind u8` then a `data bytes32`: the layout of `WS_RECV` and `WS_SEND`.
fn kind_and_data(kind: u8, data: &[u8]) -> Vec<u8> {
    let mut out = vec![kind];
    out.extend_from_slice(&string32(data));
    out
}

/// A `u32` length, then the bytes: the layout of `bytes32` and `string32`.
fn string32(bytes: &[u8]) -> Vec<u8> {
    let mut out = u32::try_from(bytes.len())
        .expect("small")
        .to_le_bytes()
        .to_vec();
    out.extend_from_slice(bytes);
    out
}

fn head() -> ReqHead {
    ReqHead {
        method: b"GET".to_vec(),
        target: b"/chat?room=1".to_vec(),
        headers: vec![(b"Host".to_vec(), b"example.test".to_vec())],
        remote_addr: "203.0.113.7".to_owned(),
        scheme: Scheme::Https,
        server_name: "example.test".to_owned(),
        server_port: 443,
        peer_addr: "203.0.113.7:50000".to_owned(),
    }
}

/// A `WS_CONNECT` payload: the head, then the subprotocols in `offered`, built
/// by hand so that a name can be anything the encoder would refuse.
fn connect_payload(offered: &[&[u8]]) -> Vec<u8> {
    let full = wire(
        &Frame::WsConnect {
            head: head(),
            subprotocols: Vec::new(),
        },
        6,
    );
    // The encoder ends an empty subprotocol list in its `u16` count: drop it.
    let mut payload = full[9..full.len() - 2].to_vec();
    payload.extend_from_slice(&u16::try_from(offered.len()).expect("small").to_le_bytes());
    for name in offered {
        payload.extend_from_slice(&string32(name));
    }
    payload
}

/// A `WS_ACCEPT` payload with an empty subprotocol and one header, built by hand
/// so that the header can be anything.
fn accept_payload(name: &[u8]) -> Vec<u8> {
    let mut out = string32(b"");
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&string32(name));
    out.extend_from_slice(&string32(b"x"));
    out
}

/// One of each websocket frame, with the type code it must carry.
fn every_ws_frame() -> Vec<(TypeCode, Frame)> {
    vec![
        (
            TypeCode::WsConnect,
            Frame::WsConnect {
                head: head(),
                subprotocols: vec!["chat".to_owned(), "v2".to_owned()],
            },
        ),
        (
            TypeCode::WsAccept,
            Frame::WsAccept {
                subprotocol: "chat".to_owned(),
                headers: vec![(b"x-app".to_vec(), b"1".to_vec())],
            },
        ),
        (
            TypeCode::WsRecv,
            Frame::WsRecv(WsMessage::Text("hello".to_owned())),
        ),
        (
            TypeCode::WsRecv,
            Frame::WsRecv(WsMessage::Bytes(vec![0, 255, 7])),
        ),
        (
            TypeCode::WsSend,
            Frame::WsSend(WsOutput::Message(WsMessage::Text("pong".to_owned()))),
        ),
        (
            TypeCode::WsSend,
            Frame::WsSend(WsOutput::Message(WsMessage::Bytes(vec![1, 2]))),
        ),
        (
            TypeCode::WsSend,
            Frame::WsSend(WsOutput::Close {
                code: 1000,
                reason: "bye".to_owned(),
            }),
        ),
        (
            TypeCode::WsSend,
            Frame::WsSend(WsOutput::Ping(b"beat".to_vec())),
        ),
        (TypeCode::WsSend, Frame::WsSend(WsOutput::Ping(Vec::new()))),
        (TypeCode::WsRecv, Frame::WsPong(vec![0, 255, 7])),
        (TypeCode::WsDisconnect, Frame::WsDisconnect { code: 1013 }),
        (TypeCode::WsOpened, Frame::WsOpened),
    ]
}

#[test]
fn each_websocket_frame_round_trips_on_its_stream() {
    for (ty, frame) in every_ws_frame() {
        let bytes = wire(&frame, 11);
        assert_eq!(
            bytes[4],
            ty.code(),
            "{} is on the wrong type code",
            ty.name()
        );
        assert_eq!(
            decode(&bytes).expect("decodes"),
            Some((11, frame)),
            "{} did not round-trip",
            ty.name()
        );
    }
}

#[test]
fn a_truncated_websocket_payload_is_refused() {
    for (ty, frame) in every_ws_frame() {
        let full = wire(&frame, 11);
        let payload_len = full.len() - 9;
        for cut in 0..payload_len {
            let mut short = full[..9 + cut].to_vec();
            let length = 5 + u32::try_from(cut).expect("small");
            short[..4].copy_from_slice(&length.to_le_bytes());
            let outcome = decode(&short);
            assert!(
                matches!(outcome, Err(FrameError::Truncated { .. })),
                "{} cut to {cut} payload bytes gave {outcome:?}",
                ty.name()
            );
        }
    }
}

#[test]
fn trailing_bytes_after_a_websocket_payload_are_refused() {
    let disconnect = frame_with_payload(TypeCode::WsDisconnect, &[0xe9, 0x03, 0]);
    assert!(matches!(
        decode(&disconnect),
        Err(FrameError::TrailingBytes { .. })
    ));
    let mut payload = kind_and_data(0, b"ok");
    payload.push(0);
    let recv = frame_with_payload(TypeCode::WsRecv, &payload);
    assert!(matches!(
        decode(&recv),
        Err(FrameError::TrailingBytes { .. })
    ));
}

#[test]
fn a_websocket_message_must_fit_the_frame_limit() {
    // 9 header bytes, 1 kind byte and a 4-byte length leave 50 bytes of data.
    let limits = Limits::new(64).expect("a valid limit");
    let fits = Frame::WsRecv(WsMessage::Bytes(vec![7; 50]));
    let mut out = Vec::new();
    limits.encode(&fits, 3, &mut out).expect("fits exactly");
    assert_eq!(out.len(), 64);

    let too_big = Frame::WsRecv(WsMessage::Bytes(vec![7; 51]));
    assert!(matches!(
        limits.encode(&too_big, 3, &mut Vec::new()),
        Err(FrameError::FrameTooLarge { .. })
    ));

    // A declared length over the limit is refused from the header alone.
    let mut decoder = Decoder::new(limits);
    decoder.push(&wire(&too_big, 3));
    assert!(matches!(
        decoder.next_frame(),
        Err(FrameError::FrameTooLarge { .. })
    ));
}

#[test]
fn a_bad_message_kind_is_refused() {
    // A close is not a `WS_RECV` kind, and a `WS_SEND` kind must be one of three.
    let recv_close = frame_with_payload(TypeCode::WsRecv, &kind_and_data(2, b"\x03\xe8"));
    assert!(matches!(
        decode(&recv_close),
        Err(FrameError::BadEnum { field: "kind", .. })
    ));
    let send_unknown = frame_with_payload(TypeCode::WsSend, &kind_and_data(9, b"x"));
    assert!(matches!(
        decode(&send_unknown),
        Err(FrameError::BadEnum { field: "kind", .. })
    ));
}

#[test]
fn a_close_code_the_wire_does_not_carry_is_refused_both_ways() {
    for code in [0u16, 999, 1004, 1005, 1006, 1015, 2999, 5000, u16::MAX] {
        assert!(!is_wire_close_code(code), "{code} is not a wire code");
        let disconnect = Frame::WsDisconnect { code };
        assert!(
            matches!(
                encode(&disconnect, 3, &mut Vec::new()),
                Err(FrameError::OutOfRange {
                    field: "close code",
                    ..
                })
            ),
            "WS_DISCONNECT encoded {code}"
        );
        let on_the_wire = frame_with_payload(TypeCode::WsDisconnect, &code.to_le_bytes());
        assert!(
            matches!(
                decode(&on_the_wire),
                Err(FrameError::OutOfRange {
                    field: "close code",
                    ..
                })
            ),
            "WS_DISCONNECT carried {code}"
        );

        let close = Frame::WsSend(WsOutput::Close {
            code,
            reason: String::new(),
        });
        assert!(
            matches!(
                encode(&close, 3, &mut Vec::new()),
                Err(FrameError::OutOfRange {
                    field: "close code",
                    ..
                })
            ),
            "WS_SEND encoded a close with {code}"
        );
        let mut close_payload = code.to_le_bytes().to_vec();
        close_payload.push(b'x');
        let close_on_the_wire =
            frame_with_payload(TypeCode::WsSend, &kind_and_data(2, &close_payload));
        assert!(
            matches!(
                decode(&close_on_the_wire),
                Err(FrameError::OutOfRange {
                    field: "close code",
                    ..
                })
            ),
            "WS_SEND carried a close with {code}"
        );
    }
}

#[test]
fn the_close_codes_the_wire_carries_round_trip() {
    for code in [
        1000u16, 1001, 1003, 1007, 1011, 1012, 1013, 1014, 3000, 4999,
    ] {
        assert!(is_wire_close_code(code), "{code} is a wire code");
        let frame = Frame::WsDisconnect { code };
        assert_eq!(
            decode(&wire(&frame, 3)).expect("decodes"),
            Some((3, frame)),
            "{code} did not round-trip"
        );
    }
}

#[test]
fn a_close_without_a_full_code_is_truncated() {
    // A close's data is a `u16` code and then the reason, so an empty close and
    // a one-byte close both end before the code does.
    let empty: &[u8] = &[];
    let one_byte: &[u8] = &[0x03];
    for data in [empty, one_byte] {
        let on_the_wire = frame_with_payload(TypeCode::WsSend, &kind_and_data(2, data));
        assert!(
            matches!(
                decode(&on_the_wire),
                Err(FrameError::Truncated {
                    field: "close code"
                })
            ),
            "a close with {} data byte(s) was not truncated",
            data.len()
        );
    }
}

#[test]
fn a_close_reason_is_at_most_123_bytes() {
    let at_limit = "r".repeat(WS_CLOSE_REASON_MAX);
    let over = "r".repeat(WS_CLOSE_REASON_MAX + 1);

    let ok = Frame::WsSend(WsOutput::Close {
        code: 1013,
        reason: at_limit,
    });
    let bytes = wire(&ok, 5);
    assert_eq!(decode(&bytes).expect("decodes"), Some((5, ok)));

    let too_long = Frame::WsSend(WsOutput::Close {
        code: 1013,
        reason: over.clone(),
    });
    assert!(matches!(
        encode(&too_long, 5, &mut Vec::new()),
        Err(FrameError::OutOfRange {
            field: "close reason",
            ..
        })
    ));

    // The same refusal on the way in: a view that sends 124 bytes is not believed.
    let mut payload = 1013u16.to_le_bytes().to_vec();
    payload.extend_from_slice(over.as_bytes());
    let on_the_wire = frame_with_payload(TypeCode::WsSend, &kind_and_data(2, &payload));
    assert!(matches!(
        decode(&on_the_wire),
        Err(FrameError::OutOfRange {
            field: "close reason",
            ..
        })
    ));
}

#[test]
fn text_must_be_valid_utf8_in_both_directions() {
    let text = frame_with_payload(TypeCode::WsRecv, &kind_and_data(0, &[0xff, 0xfe]));
    assert!(matches!(
        decode(&text),
        Err(FrameError::NotUtf8 { field: "data" })
    ));
    let send = frame_with_payload(TypeCode::WsSend, &kind_and_data(0, &[0xc3]));
    assert!(matches!(
        decode(&send),
        Err(FrameError::NotUtf8 { field: "data" })
    ));

    // A close's reason is text too.
    let mut close = 1000u16.to_le_bytes().to_vec();
    close.push(0xff);
    let close = frame_with_payload(TypeCode::WsSend, &kind_and_data(2, &close));
    assert!(matches!(
        decode(&close),
        Err(FrameError::NotUtf8 {
            field: "close reason"
        })
    ));

    // The same bytes are a perfectly good binary message.
    let bytes = frame_with_payload(TypeCode::WsRecv, &kind_and_data(1, &[0xff, 0xfe]));
    assert!(decode(&bytes).expect("decodes").is_some());
}

#[test]
fn a_view_may_not_write_message_framing_headers_on_its_101() {
    // A `101` has no body, so `http` owns every framing header: a view that names
    // one is refused in both directions, like the handshake headers.
    let names: [&[u8]; 6] = [
        b"Content-Length",
        b"transfer-encoding",
        b"Trailer",
        b"Keep-Alive",
        b"TE",
        b"proxy-connection",
    ];
    for name in names {
        let frame = Frame::WsAccept {
            subprotocol: String::new(),
            headers: vec![(name.to_vec(), b"0".to_vec())],
        };
        assert!(
            matches!(
                encode(&frame, 4, &mut Vec::new()),
                Err(FrameError::OutOfRange {
                    field: "headers",
                    ..
                })
            ),
            "{} was encoded",
            String::from_utf8_lossy(name)
        );
        let on_the_wire = frame_with_payload(TypeCode::WsAccept, &accept_payload(name));
        assert!(
            matches!(
                decode(&on_the_wire),
                Err(FrameError::OutOfRange {
                    field: "headers",
                    ..
                })
            ),
            "{} was decoded",
            String::from_utf8_lossy(name)
        );
    }
    let ordinary = Frame::WsAccept {
        subprotocol: String::new(),
        headers: vec![(b"x-app".to_vec(), b"1".to_vec())],
    };
    assert!(encode(&ordinary, 4, &mut Vec::new()).is_ok());
}

#[test]
fn a_view_may_not_write_the_handshake_headers() {
    // `http` writes the `101`, its `Upgrade` and `Connection` headers and every
    // `Sec-WebSocket-*`, so a view that names one is refused in both directions.
    let names: [&[u8]; 6] = [
        b"Sec-WebSocket-Accept",
        b"sec-websocket-protocol",
        b"SEC-WEBSOCKET-EXTENSIONS",
        b"Upgrade",
        b"connection",
        b"UPGRADE",
    ];
    for name in names {
        let frame = Frame::WsAccept {
            subprotocol: String::new(),
            headers: vec![(name.to_vec(), b"x".to_vec())],
        };
        assert!(
            matches!(
                encode(&frame, 4, &mut Vec::new()),
                Err(FrameError::OutOfRange {
                    field: "headers",
                    ..
                })
            ),
            "{} was encoded",
            String::from_utf8_lossy(name)
        );
        let on_the_wire = frame_with_payload(TypeCode::WsAccept, &accept_payload(name));
        assert!(
            matches!(
                decode(&on_the_wire),
                Err(FrameError::OutOfRange {
                    field: "headers",
                    ..
                })
            ),
            "{} was decoded",
            String::from_utf8_lossy(name)
        );
    }

    // Only the exact names are refused: a header that merely starts with one is
    // the view's to send.
    let ordinary_names: [&[u8]; 3] = [b"x-app", b"x-connection-id", b"Upgrades-Hint"];
    for name in ordinary_names {
        let ordinary = frame_with_payload(TypeCode::WsAccept, &accept_payload(name));
        assert!(
            decode(&ordinary).expect("decodes").is_some(),
            "{} was refused",
            String::from_utf8_lossy(name)
        );
    }
}

#[test]
fn a_subprotocol_with_a_line_break_or_nul_is_refused_both_ways() {
    let hostile: [&[u8]; 4] = [b"chat\r\nSet-Cookie: x", b"a\nb", b"a\rb", b"a\0b"];
    for name in hostile {
        let subprotocol = String::from_utf8(name.to_vec()).expect("utf-8 fixture");

        let accept = Frame::WsAccept {
            subprotocol: subprotocol.clone(),
            headers: Vec::new(),
        };
        assert!(
            matches!(
                encode(&accept, 4, &mut Vec::new()),
                Err(FrameError::OutOfRange {
                    field: "subprotocol",
                    ..
                })
            ),
            "WS_ACCEPT encoded {subprotocol:?}"
        );
        let on_the_wire = frame_with_payload(TypeCode::WsAccept, &accept_with(name));
        assert!(
            matches!(
                decode(&on_the_wire),
                Err(FrameError::OutOfRange {
                    field: "subprotocol",
                    ..
                })
            ),
            "WS_ACCEPT carried {subprotocol:?}"
        );

        let connect = Frame::WsConnect {
            head: head(),
            subprotocols: vec![subprotocol.clone()],
        };
        assert!(
            matches!(
                encode(&connect, 4, &mut Vec::new()),
                Err(FrameError::OutOfRange {
                    field: "subprotocol",
                    ..
                })
            ),
            "WS_CONNECT encoded {subprotocol:?}"
        );
        let on_the_wire = frame_with_payload(TypeCode::WsConnect, &connect_payload(&[name]));
        assert!(
            matches!(
                decode(&on_the_wire),
                Err(FrameError::OutOfRange {
                    field: "subprotocol",
                    ..
                })
            ),
            "WS_CONNECT carried {subprotocol:?}"
        );
    }

    // A name that is only ASCII and printable is the scheduler's to compare.
    let offered: [&[u8]; 2] = [b"chat", b"v2"];
    let plain = frame_with_payload(TypeCode::WsConnect, &connect_payload(&offered));
    assert!(decode(&plain).expect("decodes").is_some());
}

/// A `WS_ACCEPT` payload with `subprotocol` and no headers, built by hand.
fn accept_with(subprotocol: &[u8]) -> Vec<u8> {
    let mut out = string32(subprotocol);
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

#[test]
fn a_lying_subprotocol_count_is_refused() {
    // With no subprotocols the frame ends in its `u16` count, so changing the
    // count to three leaves two entries that are not on the wire.
    let mut bytes = wire(
        &Frame::WsConnect {
            head: head(),
            subprotocols: Vec::new(),
        },
        6,
    );
    let last = bytes.len() - 2;
    bytes[last..].copy_from_slice(&3u16.to_le_bytes());
    assert!(matches!(
        decode(&bytes),
        Err(FrameError::Truncated {
            field: "subprotocol"
        })
    ));
}

#[test]
fn debug_never_prints_a_websocket_message_or_a_handshake_value() {
    // A request target prints its path only: the query string can carry a token.
    let mut connect_head = head();
    connect_head.target = b"/chat?token=s3cret".to_vec();
    let connect = format!(
        "{:?}",
        Frame::WsConnect {
            head: connect_head,
            subprotocols: vec!["chat".to_owned()],
        }
    );
    assert!(!connect.contains("s3cret"), "{connect}");
    assert!(connect.contains("/chat"), "{connect}");

    let recv_text = format!(
        "{:?}",
        Frame::WsRecv(WsMessage::Text("secret-token-123".to_owned()))
    );
    assert!(!recv_text.contains("secret"), "{recv_text}");
    assert!(recv_text.contains("len"), "{recv_text}");

    let recv_bytes = format!(
        "{:?}",
        Frame::WsRecv(WsMessage::Bytes(b"s3cret-bytes".to_vec()))
    );
    assert!(!recv_bytes.contains("s3cret"), "{recv_bytes}");
    assert!(recv_bytes.contains("len"), "{recv_bytes}");

    let send_message = format!(
        "{:?}",
        Frame::WsSend(WsOutput::Message(WsMessage::Text(
            "s3cret-reply".to_owned()
        )))
    );
    assert!(!send_message.contains("s3cret"), "{send_message}");

    let close = format!(
        "{:?}",
        Frame::WsSend(WsOutput::Close {
            code: 1000,
            reason: "private-reason".to_owned(),
        })
    );
    assert!(!close.contains("private"), "{close}");
    assert!(close.contains("1000"), "{close}");

    let disconnect = format!("{:?}", Frame::WsDisconnect { code: 1013 });
    assert!(disconnect.contains("1013"), "{disconnect}");

    let accept = format!(
        "{:?}",
        Frame::WsAccept {
            subprotocol: "chat".to_owned(),
            headers: vec![(b"x-app".to_vec(), b"hidden-value".to_vec())],
        }
    );
    assert!(!accept.contains("hidden-value"), "{accept}");
    assert!(accept.contains("x-app"), "{accept}");
}

#[test]
fn a_ping_and_a_pong_carry_at_most_125_bytes_both_ways() {
    let full = vec![7_u8; 125];
    let over = vec![7_u8; 126];
    for frame in [
        Frame::WsSend(WsOutput::Ping(full.clone())),
        Frame::WsPong(full.clone()),
    ] {
        assert_eq!(
            decode(&wire(&frame, 3)).expect("decodes"),
            Some((3, frame.clone()))
        );
    }
    assert!(matches!(
        encode(
            &Frame::WsSend(WsOutput::Ping(over.clone())),
            3,
            &mut Vec::new()
        ),
        Err(FrameError::OutOfRange { field: "data", .. })
    ));
    assert!(matches!(
        encode(&Frame::WsPong(over.clone()), 3, &mut Vec::new()),
        Err(FrameError::OutOfRange { field: "data", .. })
    ));
    let ping = frame_with_payload(TypeCode::WsSend, &kind_and_data(3, &over));
    assert!(matches!(
        decode(&ping),
        Err(FrameError::OutOfRange { field: "data", .. })
    ));
    let pong = frame_with_payload(TypeCode::WsRecv, &kind_and_data(4, &over));
    assert!(matches!(
        decode(&pong),
        Err(FrameError::OutOfRange { field: "data", .. })
    ));
}

#[test]
fn a_ping_is_not_utf8_checked_and_each_kind_travels_one_way() {
    let ping = frame_with_payload(TypeCode::WsSend, &kind_and_data(3, &[0xff, 0xfe]));
    assert!(decode(&ping).expect("decodes").is_some());

    let pong_on_send = frame_with_payload(TypeCode::WsSend, &kind_and_data(4, b"p"));
    assert!(matches!(
        decode(&pong_on_send),
        Err(FrameError::BadEnum { field: "kind", .. })
    ));
    let ping_on_recv = frame_with_payload(TypeCode::WsRecv, &kind_and_data(3, b"p"));
    assert!(matches!(
        decode(&ping_on_recv),
        Err(FrameError::BadEnum { field: "kind", .. })
    ));

    // A pong on `WS_RECV` is the pong, never a message.
    let pong = frame_with_payload(TypeCode::WsRecv, &kind_and_data(4, b"p"));
    assert!(matches!(
        decode(&pong).expect("decodes"),
        Some((_, Frame::WsPong(data))) if data == b"p"
    ));
}

#[test]
fn debug_never_prints_a_ping_or_pong_payload() {
    let ping = format!(
        "{:?}",
        Frame::WsSend(WsOutput::Ping(b"s3cret-ping".to_vec()))
    );
    let pong = format!("{:?}", Frame::WsPong(b"s3cret-pong".to_vec()));
    assert!(!ping.contains("s3cret"), "{ping}");
    assert!(!pong.contains("s3cret"), "{pong}");
    assert!(pong.contains("len"), "{pong}");
}
