//! The Node view kind: a Blastit-managed `node` process per view, speaking
//! `view.chan` (ADR-0018 points 1 to 5).
//!
//! A Node view is a view process like any other. This crate forks it into the
//! view's child plan, execs the pinned `node` by descriptor with a swapped
//! environment, and runs the bootstrap this crate embeds, sealed in memory:
//! [`NodeRuntime`] holds the pins, [`fork_node_view`] starts the process, and the
//! bootstrap answers `view.chan` through the napi-rs shim (`crates/blastit-node-shim`).
//!
//! What this crate does **not** do: it reads no environment variable (the
//! composition root swaps it and passes it in), it chooses no `node` path (the
//! caller does), and it installs no routing or dispatch. Those belong to the
//! composition root and the scheduler, in the slice that wires this crate into
//! `blastit`.
//!
//! ```text
//! NodeRuntime::prepare(node, shim, entry, identity)            // pins, seals the bootstrap
//! fork_node_view(NodeViewSpawn { ctx, runtime, working_dir, env, .. }, forker)
//!     -> ForkedNodeView { pid, scheduler_end, stdout, stderr, fork_ms }
//! await_ready(forked, route, within)   // the boot probe: READY, or the refusal sentence
//! NodeRuntime::verify_pins()    // before the view is used again: a replaced file is refused
//! ```

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod bootstrap;
mod error;
mod pin;
mod probe;
mod refusal;
mod runtime;
mod spawn;
mod surface;
mod syntax;

pub use crate::error::NodeError;
pub use crate::pin::group_or_other_writable;
pub use crate::probe::{Check, ProbeWatch, await_ready, probe_ready};
pub use crate::refusal::ReadyRefusal;
pub use crate::runtime::{
    BootIdentity, EntryRecord, MIN_NODE_MAJOR, NodeMode, NodeRuntime, ViteBoot, node_major,
};
pub use crate::spawn::{ForkedNodeView, NodeViewSpawn, child_env, fork_node_probe, fork_node_view};
pub use crate::surface::Surface;
