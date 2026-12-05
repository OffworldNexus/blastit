//! Websockets at the client edge (ADR-0018 point 8).
//!
//! `http` takes the RFC 6455 upgrade itself: it validates the handshake
//! ([`handshake`]), forwards `WS_CONNECT`, writes the `101` once the scheduler
//! accepts, and then terminates the framing ([`session`]). Masks, opcodes, RSV
//! bits, fragments, pings and UTF-8 never reach the view: the view sees only
//! whole `WS_RECV` messages and writes whole `WS_SEND` messages. The framing is
//! `blastit-ws`'s codec; this module decides what each event means for the
//! stream.

mod handshake;
mod session;

pub(crate) use handshake::{Handshake, Upgrade, check, switching_protocols, upgrade_kind};
pub(crate) use session::run as run_session;
