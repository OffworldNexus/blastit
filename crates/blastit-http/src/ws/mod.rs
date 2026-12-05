//! Websockets at the client edge (ADR-0018 point 8).
//!
//! `http` takes the RFC 6455 upgrade itself: it validates the handshake
//! ([`handshake`]), forwards `WS_CONNECT`, writes the `101` once the scheduler
//! accepts, and then terminates the framing ([`session`]). Masks, opcodes, RSV
//! bits, fragments and UTF-8 never reach the view. A ping is written for the
//! client on the view's `WS_SEND` ping, and a client's pong reaches the view as
//! `WS_PONG` only when it answers that ping ([`heartbeat`]). The framing is
//! `blastit-ws`'s codec; this module decides what each event means for the
//! stream.

mod close;
mod handshake;
mod heartbeat;
mod inbound;
mod session;

pub(crate) use handshake::{Handshake, Upgrade, check, switching_protocols, upgrade_kind};
pub(crate) use session::run as run_session;
