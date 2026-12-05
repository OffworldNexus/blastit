//! The `http` side of `ws.ping()` (ADR-0018 point 8, Heartbeat): the one
//! outstanding ping per socket, the one pong that answers it, and the budget on
//! the client's own pings.
//!
//! `http` never times a pong and never adds a knob: liveness is the app's
//! heartbeat. A pong that answers nothing is dropped here and never reaches the
//! view, so an unsolicited pong cannot keep a socket open.

use std::time::Duration;

use tokio::time::Instant;

/// Client pings answered per second. Beyond that they are dropped unanswered, so a
/// flood costs the view nothing and keeps no socket alive.
const CONTROL_PER_SECOND: u32 = 10;

/// The ping `http` last wrote to the client, and that no pong has answered yet.
///
/// A ping is written as soon as the view sends it, and the write is awaited, so a
/// ping is never waiting unwritten. A newer ping replaces the outstanding one, so
/// pings never queue in `http`: RFC 6455 §5.5.3 lets the peer answer only the
/// latest one.
#[derive(Debug, Default)]
pub(super) struct Heartbeat {
    outstanding: Option<Vec<u8>>,
}

impl Heartbeat {
    /// The view's ping was written: it is now the outstanding ping.
    pub(super) fn written(&mut self, payload: &[u8]) {
        self.outstanding = Some(payload.to_vec());
    }

    /// Whether a client pong answers the outstanding ping. The one that does clears
    /// it, so each ping gets at most one pong relayed to the view.
    pub(super) fn answer(&mut self, payload: &[u8]) -> bool {
        if self.outstanding.as_deref() == Some(payload) {
            self.outstanding = None;
            true
        } else {
            false
        }
    }
}

/// At most [`CONTROL_PER_SECOND`] client pings a second are answered; the rest are
/// ignored.
#[derive(Debug, Default)]
pub(super) struct ControlBudget {
    window: Option<Instant>,
    used: u32,
}

impl ControlBudget {
    pub(super) fn allow(&mut self, now: Instant) -> bool {
        match self.window {
            Some(start) if now.duration_since(start) < Duration::from_secs(1) => {}
            _ => {
                self.window = Some(now);
                self.used = 0;
            }
        }
        if self.used < CONTROL_PER_SECOND {
            self.used += 1;
            true
        } else {
            false
        }
    }
}
