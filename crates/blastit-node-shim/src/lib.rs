//! The Node-API addon the view bootstrap loads (ADR-0018 points 2 and 4).
//!
//! It is **sans-IO**: no socket, no thread, no async runtime and no secret. The
//! bootstrap reads `view.chan` through `net.Socket({ fd })` and hands the bytes to
//! [`codec`], which decodes them with the canonical `blastit-frame` codec and
//! encodes what the view sends back. The frame vocabulary is `blastit-frame`'s,
//! unchanged, so the view's wire is the one the WSGI and PHP views speak.
//!
//! Per-flow CPU accounting (`COST`, ADR-0018 point 7) is not here: it is #220, and
//! nothing in this crate reads a thread clock or emits a `COST` frame yet.
//!
//! The Node glue is behind the `node` feature. Without it the crate is a plain
//! library whose [`codec`] the tests exercise without a Node process.

#![deny(missing_docs)]

pub mod codec;
pub mod notice;
pub mod ws;

#[cfg(feature = "node")]
mod addon;
