//! The Node-API addon the view bootstrap loads (ADR-0018 points 2 and 4).
//!
//! It is **sans-IO**: no socket, no thread, no async runtime and no secret. The
//! bootstrap reads `view.chan` through `net.Socket({ fd })` and hands the bytes to
//! [`codec`], which decodes them with the canonical `blastit-frame` codec and
//! encodes what the view sends back. The frame vocabulary is `blastit-frame`'s,
//! unchanged, so the view's wire is the one the WSGI and PHP views speak.
//!
//! Per-flow CPU accounting (`COST`, ADR-0018 point 7) has its two halves here: the
//! thread CPU clock ([`clock`], exposed as `threadCpuNs()`) and the `COST` frame
//! encoder (`encodeCost`, built on the canonical `blastit-frame` codec). The shim
//! reads and encodes; it never attributes. Which flow a reading belongs to, and when
//! it is sent, is the bootstrap's job (#454).
//!
//! The Node glue is behind the `node` feature. Without it the crate is a plain
//! library whose [`codec`] and [`clock`] the tests exercise without a Node process.

#![deny(missing_docs)]

pub mod clock;
pub mod codec;
pub mod notice;
pub mod ws;

#[cfg(feature = "node")]
mod addon;
