//! The typed frame vocabulary for `http.chan` and `view.chan`
//! (ARCHITECTURE.md §3, §3.1).
//!
//! # Payload encoding
//!
//! The header is fixed (`u32 length | u8 type | u32 id`, little-endian). The
//! payload of each frame kind is a flat sequence of fields, with no padding
//! and no optional parts:
//!
//! * `u8`, `u16`, `u32`, `u64`, `i32`: the little-endian integer itself.
//! * `bytes32`: a `u32` byte length followed by that many raw bytes.
//! * `string32`: a `bytes32` that must be valid UTF-8.
//! * `count × …`: a `u16` count followed by that many entries.
//!
//! | Type | Code | Payload |
//! |---|---|---|
//! | `REQ_HEAD` | `0x01` | `method bytes32`, `target bytes32`, `headers` (`u16` count of `name bytes32` + `value bytes32`), `remote_addr string32`, `scheme u8`, `server_name string32`, `server_port u16`, `peer_addr string32` |
//! | `REQ_BODY` | `0x02` | the body bytes, raw |
//! | `REQ_END` | `0x03` | empty |
//! | `CANCEL` | `0x04` | empty |
//! | `RESP_HEAD` | `0x05` | `status u16`, `reason bytes32`, `headers` as in `REQ_HEAD` |
//! | `RESP_BODY` | `0x06` | the body bytes, raw |
//! | `RESP_END` | `0x07` | empty |
//! | `RESP_END_COST` | `0x0C` | `cost_ns u64`, `cpu_ns u64` |
//! | `COST` | `0x0D` | `cpu_ns u64` |
//! | `RESP_ABORT` | `0x08` | `reason string32` |
//! | `DONE` | `0x09` | `outcome u8` |
//! | `READY` | `0x0A` | empty |
//! | `WINDOW` | `0x0B` | `bytes u32` |
//! | `WS_CONNECT` | `0x0E` | `REQ_HEAD` fields, then `subprotocols` (`u16` count × `string32`) |
//! | `WS_ACCEPT` | `0x0F` | `subprotocol string32`, `headers` as in `RESP_HEAD` (no `Sec-WebSocket-*`) |
//! | `WS_RECV` | `0x10` | `kind u8` (`0` text, `1` bytes, `4` pong), `data bytes32` |
//! | `WS_SEND` | `0x11` | `kind u8` (`0` text, `1` bytes, `2` close, `3` ping), `data bytes32`; a close's data is `code u16` and at most 123 bytes of reason |
//! | `WS_DISCONNECT` | `0x12` | `code u16` |
//!
//! A websocket is one stream of `view.chan` (ADR-0018 point 8). Each message
//! is one frame, so it must fit the channel's limit with its header. Text is
//! valid UTF-8, and a close code must be one RFC 6455 §7.4 allows on the wire.
//! A ping (`WS_SEND`) and a pong (`WS_RECV`) carry at most 125 bytes, which RFC
//! 6455 §5.5 allows a control frame, and neither is checked as UTF-8 (ADR-0018
//! point 8).
//! The order in which these frames may arrive is the scheduler's to enforce.
//!
//! `RESP_END` and `RESP_END_COST` are the two wire forms of the same frame
//! kind: the view that measured what the request cost it (D5) sends the second,
//! and one that has nothing to report — a build from before D5, a response the
//! view refused from the I/O thread — sends the first. The scheduler accepts
//! both, and charges the flow the time it observed itself when there is no
//! report, so the two ends are not lockstep and a lost report is a fallback
//! rather than a protocol error. A code this crate does not know is still
//! forwarded byte for byte by the raw layer.
//!
//! `COST` is the thread CPU a view spent since its previous send, and it comes
//! right before each `RESP_HEAD`, `RESP_BODY` or `RESP_END` (and `RESP_ABORT`)
//! the view sends (ADR-0018). The scheduler debits the flow at that moment and
//! never forwards the frame to the client. A view that sends no `COST` is still
//! accepted: its CPU is then charged at the close, from `RESP_END_COST`.
//!
//! `READY` is what a freshly forked view sends on `view.chan` before the
//! scheduler may dispatch to it (§4); it is view-chan only.
//!
//! `DONE`'s `outcome` says how the request's worker thread ended, which is a
//! different fact from the status it may have answered: `completed` (the
//! handler returned), `aborted` (the client went away), `errored` (the
//! runtime's own failure) or `bailed` (a contained
//! `exit()`/`die()`/fatal). A `500` an app answers itself and a `500` a dying
//! handler leaves behind are identical on `RESP_HEAD`, so the outcome — not the
//! status — is what the scheduler may trust for "the view failed mid-request".
//!
//! `WINDOW` is per-stream flow control (§3.1): it grants the receiver of a
//! body permission to send `bytes` more body bytes on that stream. Towards
//! the client (http → scheduler → view) it credits the response body; towards
//! the app (view → scheduler → http) it credits the request body. Each body
//! starts with [`INITIAL_WINDOW`] bytes of credit. A sender never sends body
//! bytes beyond its credit, so no buffer on the path grows past the window,
//! and no shared channel ever waits for one slow stream.
//!
//! Decoding is strict: a payload with trailing bytes, a field that does not
//! fit, an undefined enum value or a non-UTF-8 `string32` is an error. Nothing
//! in this module panics on input, whatever the bytes are.
//!
//! Beyond the encoding, two fields are range-checked in both directions:
//! `RESP_HEAD.status` must be in [`MIN_STATUS`]`..=`[`MAX_STATUS`]
//! (`100..=999`), and [`crate::ExitStatus::Signal`] must be a plausible signal
//! number (see [`crate::ctl::MIN_SIGNAL`], [`crate::ctl::MAX_SIGNAL`]).
//!
//! # Log safety
//!
//! [`Debug`](core::fmt::Debug) is implemented by hand for [`Frame`],
//! [`ReqHead`] and [`RespHead`], and nowhere prints a header value or a body:
//! those routinely carry personal data and secrets and are never logged
//! (ARCHITECTURE.md §8.1). A head prints its method, the *path* of its target
//! (query strings are dropped), its header names, and its connection facts; a
//! body prints its length. Use the accessors when the bytes themselves are
//! needed.
//!
//! ```text
//! ReqHead { method: "GET", path: "/search", headers: ["Host", "Cookie"],
//!           remote_addr: "203.0.113.7", scheme: Https, server_port: 443, .. }
//! RespBody { len: 5120 }
//! ```
//!
//! `server_name` is the `Host` header's value, so it is left out too.

mod codes;
mod head;
mod log;
mod message;
mod websocket;

pub use self::codes::{DoneOutcome, Scheme, TypeCode};
pub use self::head::{INITIAL_WINDOW, MAX_STATUS, MIN_STATUS, ReqHead, RequestCost, RespHead};
pub use self::message::Frame;
pub use self::websocket::{
    WS_CLOSE_REASON_MAX, WS_INBOUND_MESSAGES, WS_VIEW_INFLIGHT, WsMessage, WsOutput,
    accept_headers_valid, is_handshake_header, is_token, is_wire_close_code,
};
