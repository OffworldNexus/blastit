//! SPIKE (ADR-0018 S0), not shipped.
//!
//! The Node-API addon the view bootstrap loads (ADR-0018 points 2 and 7), built
//! with the `node` feature. It is **sans-IO**: it owns no socket, no thread and
//! no runtime. The bootstrap reads `view.chan` through `net.Socket({ fd })` and
//! hands the bytes to `codec`; [`clock`] reads the calling thread's CPU time
//! for the per-send charge that a later slice wires up.
//!
//! The frame vocabulary is `blastit-frame`'s, unchanged. The codes the ADR adds
//! and `blastit-frame` does not define yet (`COST` `0x0D`, `WS_*` `0x0E`–`0x12`)
//! live in [`spike_wire`], local to this crate, so the canonical codec is not
//! touched by a spike. [`spike_wire`] and [`ws`] are napi-free and build in every
//! configuration; only the Node glue is behind `node`.

pub mod clock;
#[cfg(feature = "node")]
pub mod codec;
pub mod spike_wire;
pub mod ws;
