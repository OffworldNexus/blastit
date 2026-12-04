//! The client side of `http.chan` (ARCHITECTURE.md §3, §3.1).
//!
//! The front end multiplexes every in-flight request over one socketpair, one
//! request per stream id:
//!
//! ```text
//! http  → REQ_HEAD, REQ_BODY*, REQ_END | CANCEL
//! http  ← RESP_HEAD, RESP_BODY*, RESP_END | RESP_ABORT
//! ```
//!
//! Two tasks own the channel. The **writer** is fed by a queue and encodes
//! whatever arrives; the **reader** decodes frames and hands each one to the
//! connection that opened the stream, dropping frames for ids nobody knows.
//! Connections only see their own [`Stream`].
//!
//! # The reader never waits for a connection
//!
//! One client that stops reading its response must not be able to hold up the
//! channel every other request shares. So the reader hands frames to a
//! connection through an *unbounded* queue and does no awaiting of its own: it
//! only ever locks a map for a moment and pushes.
//!
//! What keeps that from growing without bound is accounting, not blocking. Each
//! stream counts the response bytes it has received but that have not been
//! handed to the client yet; once that reaches
//! [`HttpConfig::stream_buffer_bytes`](crate::HttpConfig::stream_buffer_bytes),
//! *that stream* fails — the scheduler is told `CANCEL`, the client connection
//! is aborted, and everything that still arrives for the id is dropped. Every
//! other stream carries on.
//!
//! Cancels take the same route: the reader never waits on the writer's queue
//! either, it drops them into a dedicated unbounded one that the writer always
//! drains first.

mod shared;
mod stream;
mod tasks;

pub use self::stream::{Chan, Stream, UploadWait};
