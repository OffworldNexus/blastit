#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Malformed websocket traffic on the real wire, through `blastit dev` (TESTING_PLAN.md
//! "Malformed websocket traffic": an unmasked, malformed or oversized frame closes
//! the connection with the standard error code, and the app never receives it).
//!
//! The view's `BLASTIT_FRAME_MAX` is set to 4096, so an 8 KiB message is over the
//! limit. Each bad frame goes on its own connection, from a client that writes the
//! bytes exactly as given (`ws_wire::frame` with `masked: false`, or a payload the
//! codec refuses):
//!
//! * an unmasked client frame is closed `1002` (RFC 6455 §5.1);
//! * an 8 KiB message is closed `1009` (the frame limit);
//! * text that is not UTF-8 is closed `1007` (RFC 6455 §8.1);
//!
//! and the app's own counter (`/received`, which only its message handler moves)
//! stays `[]` through all three. A valid message on a fresh connection is then
//! echoed and counted, so the counter is shown to work. Each leg runs on every Node
//! under test.

use crate::node_boot::{Boot, for_each_node_env};
use crate::ws_wire::{OP_BINARY, OP_TEXT, Socket, frame, open_accepted};
use serde_json::json;

/// The `ws` echo entry, with its message counter on `/received`.
const WS_BLASTFILE: &str = "app \"ws\"\n\nentrypoint node \"ws-echo.mjs\"\n\nview site \"/*\" {}\n";
/// The view's frame limit for this leg: `BLASTIT_FRAME_MAX`, in bytes.
const FRAME_MAX: &str = "4096";
/// A message over [`FRAME_MAX`].
const OVERSIZED: usize = 8192;

/// Opens an upgrade on `boot` and returns its socket (the `101` is asserted).
fn open(boot: &Boot) -> Socket {
    open_accepted(boot.port, "/", &[]).unwrap_or_else(|err| panic!("{err}\n{}", boot.log()))
}

#[test]
fn an_unmasked_frame_closes_1002_and_the_app_never_sees_it() {
    for_each_node_env(
        "node-ws",
        "ws-unmasked",
        WS_BLASTFILE,
        &[],
        &[("BLASTIT_FRAME_MAX", FRAME_MAX)],
        |boot, node| {
            let line = node.version.as_str();
            let mut socket = open(boot);
            socket
                .send_raw(&frame(OP_TEXT, b"unmasked", false))
                .unwrap();
            assert_eq!(
                socket.expect_close().unwrap(),
                1002,
                "{line}: RFC 6455 §5.1: an unmasked client frame is a protocol error"
            );
            assert_eq!(
                boot.json("/received"),
                json!([]),
                "{line}: the app never received the unmasked frame"
            );
        },
    );
}

#[test]
fn an_oversized_message_closes_1009_and_the_app_never_sees_it() {
    for_each_node_env(
        "node-ws",
        "ws-oversized",
        WS_BLASTFILE,
        &[],
        &[("BLASTIT_FRAME_MAX", FRAME_MAX)],
        |boot, node| {
            let line = node.version.as_str();
            let mut socket = open(boot);
            socket.send(OP_BINARY, &[0x61_u8; OVERSIZED]).unwrap();
            assert_eq!(
                socket.expect_close().unwrap(),
                1009,
                "{line}: a message over BLASTIT_FRAME_MAX is too big"
            );
            assert_eq!(
                boot.json("/received"),
                json!([]),
                "{line}: the app never received the oversized message"
            );
        },
    );
}

#[test]
fn text_that_is_not_utf8_closes_1007_and_the_app_never_sees_it() {
    for_each_node_env(
        "node-ws",
        "ws-badutf8",
        WS_BLASTFILE,
        &[],
        &[("BLASTIT_FRAME_MAX", FRAME_MAX)],
        |boot, node| {
            let line = node.version.as_str();
            let mut socket = open(boot);
            socket.send(OP_TEXT, &[0xff, 0xfe, 0xfd]).unwrap();
            assert_eq!(
                socket.expect_close().unwrap(),
                1007,
                "{line}: RFC 6455 §8.1: text that is not UTF-8 is invalid data"
            );
            assert_eq!(
                boot.json("/received"),
                json!([]),
                "{line}: the app never received the invalid text"
            );
        },
    );
}

/// All three bad frames, then a valid message on a fresh connection: the view is
/// still serving, the valid message is echoed, and the app counts exactly that one.
#[test]
fn after_three_malformed_frames_a_valid_message_is_echoed_and_counted_once() {
    for_each_node_env(
        "node-ws",
        "ws-after-malformed",
        WS_BLASTFILE,
        &[],
        &[("BLASTIT_FRAME_MAX", FRAME_MAX)],
        |boot, node| {
            let line = node.version.as_str();
            let mut unmasked = open(boot);
            unmasked.send_raw(&frame(OP_TEXT, b"x", false)).unwrap();
            assert_eq!(unmasked.expect_close().unwrap(), 1002, "{line}");
            let mut oversized = open(boot);
            oversized.send(OP_BINARY, &[0_u8; OVERSIZED]).unwrap();
            assert_eq!(oversized.expect_close().unwrap(), 1009, "{line}");
            let mut bad_utf8 = open(boot);
            bad_utf8.send(OP_TEXT, &[0xc3, 0x28]).unwrap();
            assert_eq!(bad_utf8.expect_close().unwrap(), 1007, "{line}");

            let mut valid = open(boot);
            valid.send_text("fine").unwrap();
            assert_eq!(
                valid.next().unwrap(),
                crate::ws_wire::Msg::Text("fine".into()),
                "{line}: the view echoes a valid message"
            );
            assert_eq!(
                boot.json("/received"),
                json!(["text"]),
                "{line}: the app counts only the valid message"
            );
        },
    );
}
