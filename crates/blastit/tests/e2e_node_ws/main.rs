#![allow(clippy::unwrap_used, clippy::expect_used)]
// The Node legs drive the `node` view; the refusal legs also drive the Python and PHP
// views. A build with none of those has nothing to boot.
#![cfg(any(feature = "node", feature = "python", feature = "php"))]
//! The websocket path of the Node view through the real `blastit dev` (ADR-0018
//! points 6 and 8), and the upgrade refusals of every runtime. One test crate, so every
//! helper has its users in it: each leg is a module, compiled only with the runtime it
//! tests, and the shared helpers are declared once, with the cfg of their users.
//!
//! * `echo`: the `ws` and `@hono/node-ws` echoes, the drop and app-ended closes.
//! * `malformed`: unmasked, oversized and non-UTF-8 frames, on the real wire.
//! * `flood`: a noisy neighbour on the same view as a quiet route.
//! * `open`: an open socket is logged `websocket` while open, and its `101` request line
//!   comes once, at its close.
//! * `heartbeat`: a `ws` server's ping and terminate, answered and silent clients, and
//!   an oversize ping from the app.
//! * `hmr`: Vite's HMR socket, edits, and a plugin that refuses a change.
//! * `refusals`: `403` for a module with no upgrade export, `--learn` routing, and
//!   `501` for WSGI and PHP.
//! * `sigterm`: `SIGTERM` closes an open socket `1001` before `blastit dev` exits.
//! * `port_race`: a boot whose first port another process holds is relaunched on a
//!   fresh one, and a boot that fails for another reason is not.
//!
//! Each leg runs on every Node under test (22, 24, 26) through `common/node_boot.rs`,
//! and speaks the wire with `common/ws_wire.rs` (standard library only).

#[path = "../common/node_boot.rs"]
mod node_boot;
#[path = "../common/ports.rs"]
mod ports;
// `views.rs` is shared with `e2e_dev.rs`, whose calibration and `Client` items this
// crate does not use. cfg cannot say "unused in this one test crate", so its
// module-level allow stays; every item this crate does use is gated where it is used.
#[cfg(feature = "node")]
#[path = "../common/heartbeat_app.rs"]
mod heartbeat_app;
#[cfg(feature = "php")]
#[path = "../common/php_host.rs"]
mod php_host;
#[path = "../common/views.rs"]
#[allow(dead_code)]
mod views;
#[cfg(feature = "node")]
#[path = "../common/ws_wire.rs"]
mod ws_wire;

#[cfg(feature = "node")]
mod echo;
#[cfg(feature = "node")]
mod flood;
#[cfg(feature = "node")]
mod heartbeat;
#[cfg(feature = "node")]
mod hmr;
#[cfg(feature = "node")]
mod malformed;
#[cfg(feature = "node")]
mod open;
#[cfg(feature = "node")]
mod port_race;
mod refusals;
#[cfg(feature = "node")]
mod sigterm;
#[cfg(feature = "node")]
#[path = "../common/silent_ws.rs"]
mod silent_ws;
