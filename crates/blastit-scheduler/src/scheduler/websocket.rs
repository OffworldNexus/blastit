//! Websocket streams: the phases a stream moves through, and the faults that
//! end one (ADR-0018 point 8).
//!
//! An upgrade arrives as `WS_CONNECT` and is admitted like any request
//! ([`Scheduler::admit_raw`]), taking a worker slot to reach its view. The
//! accept gives that slot back, and the stream keeps its view's request id until
//! the view's `DONE`. The socket is logged as open only when http's `WS_OPENED`
//! says the client has its `101`; a `WS_DISCONNECT` before that is a failed
//! upgrade, logged with no status. Each inbound `WS_RECV` is a queue item under the route's
//! websocket key ([`ws_route_key`]): it never takes a worker slot, and it waits
//! only for a live view and for room in that view (at most
//! `blastit_frame::WS_VIEW_INFLIGHT` unacknowledged messages per socket).
//!
//! A frame out of order is a fault ([`Scheduler::ws_fault`]): an accepted socket
//! is closed `1011`, a stream that never accepted is answered `502`, and the
//! view is recycled. A drain ends every open socket `1001` ([`drain`]). Submodules:
//! `begin` routes an upgrade, `admit` takes the http side and the queue, `view`
//! takes the view's frames, and `drain` ends the open sockets on `DRAIN`.

mod admit;
mod begin;
mod drain;
mod expire;
mod view;

use blastit_frame::{Frame, WsMessage, WsOutput};

use super::*;

/// The queue key bit that marks a websocket item. A route index never sets it,
/// so a route's requests and its websocket messages never share a key.
pub(super) const WS_KEY: u32 = 1 << 31;

/// The `reason` a view is recycled with when it breaks the websocket order.
pub(super) const WS_FAULT: &str = "websocket_fault";

/// The close code of a socket the scheduler ends because it cannot serve it now:
/// the client's `1013`, "try again later" (RFC 6455 §7.4.1, ADR-0018 point 8).
pub(super) const TRY_AGAIN_LATER: u16 = 1013;

/// The reason a `1013` close carries. It is at most 123 UTF-8 bytes (RFC 6455
/// §5.5.1 limits a control frame to 125 bytes, and the close code takes two).
pub(super) const TRY_AGAIN_REASON: &str = "blastit: view busy, try again";

/// The close code of a socket a drain ends: `1001`, "going away" (RFC 6455
/// §7.4.1). `SIGTERM` sends it, so a client learns the server is stopping rather
/// than that it failed (ADR-0018 point 8).
pub(super) const GOING_AWAY: u16 = 1001;

/// The reason a `1001` close carries, at most 123 UTF-8 bytes.
pub(super) const GOING_AWAY_REASON: &str = "blastit: server shutting down";

/// The status a websocket is answered with, and so the one its `request` event
/// reports: `http` writes it, and the scheduler records it only once `WS_OPENED`
/// says the client has it (ADR-0018 point 8).
pub(super) const SWITCHING_PROTOCOLS: u16 = 101;

/// Where a websocket stream is in its life (ADR-0018 point 8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WsPhase {
    /// `WS_CONNECT` went to the view, which has not accepted yet.
    Connecting,
    /// The view refused the upgrade with a `3xx`–`5xx` head, or a close: the
    /// refusal is the answer, and no accept can follow it.
    Refused,
    /// The view accepted, and `WS_ACCEPT` reached http, which has not yet said the
    /// `101` went out. A `WS_DISCONNECT` now is a failed upgrade.
    Accepting,
    /// The client has its `101` (`WS_OPENED` arrived): the socket is open.
    Open,
    /// The view sent its close, and that close reached http.
    Closed,
    /// `WS_DISCONNECT` went to the view. Nothing more is sent to it.
    Disconnected,
    /// The scheduler ended the stream itself (a fault). What the view or http
    /// still sends is dropped.
    Ended,
}

/// The websocket state of a stream, kept beside its request.
pub(super) struct WsStream {
    /// Where the stream is.
    pub(super) phase: WsPhase,
    /// The subprotocols the client offered, byte for byte.
    pub(super) offered: Vec<String>,
    /// Inbound items waiting for admission, oldest first.
    pub(super) inbound: VecDeque<Inbound>,
    /// Admitted items the view has not acknowledged yet. At
    /// [`blastit_frame::WS_VIEW_INFLIGHT`] the socket waits outside the queue.
    pub(super) in_view: usize,
}

impl WsStream {
    /// The state of an upgrade that has just been routed.
    pub(super) fn connecting(offered: Vec<String>) -> Self {
        Self {
            phase: WsPhase::Connecting,
            offered,
            inbound: VecDeque::new(),
            in_view: 0,
        }
    }
}

/// The queue key of a route's websocket items.
pub(super) fn ws_route_key(route: usize) -> u32 {
    u32::try_from(route).unwrap_or(u32::MAX >> 1) | WS_KEY
}

/// The credit a message costs, which is what `WINDOW` grants back: its length,
/// and never less than one byte (see [`WsMessage::credit`]).
pub(super) fn message_len(message: &WsMessage) -> u32 {
    message.credit()
}

/// The credit a ping or a pong costs: its application data, and never less than
/// one byte, as a message's does. Ping data is flow control, never a charge.
pub(super) fn payload_len(data: &[u8]) -> u32 {
    u32::try_from(data.len()).unwrap_or(u32::MAX).max(1)
}

/// The download credit an outbound frame spends, which `http` restores on the
/// client's side: a message or a ping for its bytes. A close spends none.
pub(super) fn spent_by(output: &WsOutput) -> Option<u32> {
    match output {
        WsOutput::Message(message) => Some(message_len(message)),
        WsOutput::Ping(data) => Some(payload_len(data)),
        WsOutput::Close { .. } => None,
    }
}

/// One inbound item waiting for admission: a client message, or the pong that
/// answers a ping the view sent. A pong is `WS_RECV` kind `4`, and it is never a
/// message to the view.
pub(super) enum Inbound {
    /// A text or binary message.
    Message(WsMessage),
    /// A pong's application data.
    Pong(Vec<u8>),
}

impl Inbound {
    /// The credit the item costs, which is what `WINDOW` grants back.
    pub(super) fn credit(&self) -> u32 {
        match self {
            Self::Message(message) => message_len(message),
            Self::Pong(data) => payload_len(data),
        }
    }

    /// The frame that carries the item to the view.
    pub(super) fn into_frame(self) -> Frame {
        match self {
            Self::Message(message) => Frame::WsRecv(message),
            Self::Pong(data) => Frame::WsPong(data),
        }
    }
}

impl Scheduler {
    /// Whether `route`'s view takes websocket upgrades.
    pub(super) fn upgrades(&self, route: usize) -> bool {
        self.routes.get(route).is_some_and(|info| info.upgrades)
    }

    /// Where `stream_id` is, when it is a websocket at all.
    pub(super) fn ws_phase(&self, stream_id: u32) -> Option<WsPhase> {
        self.requests
            .get(&stream_id)?
            .ws
            .as_ref()
            .map(|ws| ws.phase)
    }

    /// Whether `stream_id` was accepted by its view: a websocket that is, was, or
    /// is about to be open.
    pub(super) fn ws_accepted(&self, stream_id: u32) -> bool {
        matches!(
            self.ws_phase(stream_id),
            Some(
                WsPhase::Accepting
                    | WsPhase::Open
                    | WsPhase::Closed
                    | WsPhase::Disconnected
                    | WsPhase::Ended
            )
        )
    }

    /// Whether http has confirmed the client has the `101` (`WS_OPENED`): the
    /// request reports it, and the socket was logged open.
    pub(super) fn ws_opened(&self, stream_id: u32) -> bool {
        self.requests
            .get(&stream_id)
            .is_some_and(|request| request.status == SWITCHING_PROTOCOLS)
    }

    /// Where the stream a view request belongs to is, if it is a websocket.
    pub(super) fn view_ws_phase(&self, key: ViewKey, id: u32) -> Option<WsPhase> {
        let &stream_id = self.dispatch.get(&(key, id))?;
        self.ws_phase(stream_id)
    }

    /// Whether a websocket queue key has a view to take its message.
    pub(super) fn ws_key_ready(&self, key: u32) -> bool {
        let route = (key & !WS_KEY) as usize;
        self.pools
            .get(&route)
            .is_some_and(|pool| !pool.views.is_empty())
    }

    /// Moves a stream to `phase`, if it is a websocket.
    pub(super) fn set_ws_phase(&mut self, stream_id: u32, phase: WsPhase) {
        if let Some(ws) = self
            .requests
            .get_mut(&stream_id)
            .and_then(|request| request.ws.as_mut())
        {
            ws.phase = phase;
        }
    }

    /// Stops a stream taking any more messages: the waiting ones are dropped,
    /// and their queue entry goes with them.
    pub(super) fn close_intake(&mut self, stream_id: u32) {
        if let Some(ws) = self
            .requests
            .get_mut(&stream_id)
            .and_then(|request| request.ws.as_mut())
        {
            ws.inbound.clear();
        }
        self.queue.remove(stream_id);
    }

    /// Ends an accepted stream the scheduler can no longer serve. A socket that is
    /// open, still waiting for its `WS_OPENED`, or whose client has disconnected, is
    /// closed `1011`; one the view closed is only finished, because its close
    /// already reached http. A socket abandoned before `WS_OPENED` is logged with no
    /// status: the scheduler never saw its `101` confirmed.
    pub(super) fn ws_abandon(
        &mut self,
        stream_id: u32,
        outcome: Outcome,
    ) -> Result<(), SchedulerError> {
        if matches!(
            self.ws_phase(stream_id),
            Some(WsPhase::Accepting | WsPhase::Open | WsPhase::Disconnected)
        ) {
            let close = WsOutput::Close {
                code: 1011,
                reason: String::new(),
            };
            self.http_push(stream_id, Frame::WsSend(close))?;
        }
        self.set_ws_phase(stream_id, WsPhase::Ended);
        self.close_intake(stream_id);
        if let Some(request) = self.requests.get_mut(&stream_id) {
            request.complete = true;
            request.outcome = outcome;
        }
        self.mark_finished(stream_id);
        self.charge(stream_id);
        self.emit_request(stream_id);
        Ok(())
    }

    /// A frame out of order on a stream: the stream fails and its view is
    /// recycled (ADR-0018 point 8). Before the handshake the client gets `502`;
    /// after it, the socket is closed `1011` by [`Scheduler::ws_abandon`].
    pub(super) fn ws_fault(&mut self, stream_id: u32) -> Result<(), SchedulerError> {
        let view = self
            .requests
            .get(&stream_id)
            .and_then(|request| request.view);
        self.fail_request(stream_id, Outcome::ViewDied, 502)?;
        // Whatever comes after a fault is dropped, not judged again.
        self.set_ws_phase(stream_id, WsPhase::Ended);
        self.close_intake(stream_id);
        if let Some((key, _)) = view {
            self.retire(key, RetireReason::Other(WS_FAULT.to_string()))?;
        }
        Ok(())
    }
}
