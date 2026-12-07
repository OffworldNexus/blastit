//! The http side of a websocket stream, and its admission: `WS_RECV` and the
//! pong that answers a ping wait in the fair queue as items of their flow, or,
//! once a socket has `WS_VIEW_INFLIGHT` unacknowledged items in its view, in the
//! socket until the view's `WINDOW` frees one. `WS_DISCONNECT` ends the view's
//! side (ADR-0018 point 8).

use blastit_frame::{Frame, WS_INBOUND_MESSAGES, WS_VIEW_INFLIGHT};

use super::super::*;
use super::{Inbound, SWITCHING_PROTOCOLS, WsPhase, ws_route_key};

impl Scheduler {
    /// A websocket frame http sent for `stream_id`, judged by the stream's phase.
    ///
    /// A frame on a stream that is not a websocket is `http`'s fault, and so is
    /// any frame that breaks the order. Only the stream the scheduler ended
    /// itself, and a stream id it never knew, take a silent drop.
    pub(in crate::scheduler) fn http_ws_frame(
        &mut self,
        stream_id: u32,
        frame: Frame,
    ) -> Result<(), SchedulerError> {
        // http's `WS_DISCONNECT` is the one a drain waits for, and it may arrive
        // after the view has already finished the request, so this comes first.
        if matches!(frame, Frame::WsDisconnect { .. }) {
            self.ws_closing.remove(&stream_id);
        }
        let Some(phase) = self.ws_phase(stream_id) else {
            if self.requests.contains_key(&stream_id) {
                return self.ws_fault(stream_id);
            }
            self.dropped += 1;
            return Ok(());
        };
        match (phase, frame) {
            (WsPhase::Ended, _) => {
                self.dropped += 1;
                Ok(())
            }
            (WsPhase::Open, Frame::WsRecv(message)) => {
                self.queue_inbound(stream_id, Inbound::Message(message))
            }
            (WsPhase::Open, Frame::WsPong(data)) => {
                self.queue_inbound(stream_id, Inbound::Pong(data))
            }
            // The view closed first: a message or a pong the client sent before it
            // learned of the close is legal, and nothing takes it.
            (WsPhase::Closed, Frame::WsRecv(_) | Frame::WsPong(_)) => {
                self.dropped += 1;
                Ok(())
            }
            // http's `WS_OPENED` after its own `WS_DISCONNECT`: the stream already
            // ended, with the outcome that disconnect gave it. It is dropped, so a
            // late frame cannot rewrite that outcome or close the stream twice.
            (WsPhase::Disconnected, Frame::WsOpened) => {
                self.dropped += 1;
                Ok(())
            }
            (
                WsPhase::Accepting | WsPhase::Open | WsPhase::Closed,
                Frame::WsDisconnect { code },
            ) => self.disconnect(stream_id, code),
            // The client has its `101`, once, before the socket's first frame. A
            // view that closed first still learns the socket is open, so its close
            // is ordered after the `101` it went out with.
            (WsPhase::Accepting | WsPhase::Closed, Frame::WsOpened)
                if !self.ws_opened(stream_id) =>
            {
                self.ws_open(stream_id);
                Ok(())
            }
            // Before the handshake, after `WS_DISCONNECT`, a second `WS_OPENED`, a
            // message before the socket is open, or a body or an end on a socket:
            // the order is broken.
            _ => self.ws_fault(stream_id),
        }
    }

    /// Takes one inbound item from http, and queues it for the view.
    ///
    /// The bytes count against http's upload credit until the view takes them,
    /// so a held item holds its window as well.
    fn queue_inbound(&mut self, stream_id: u32, item: Inbound) -> Result<(), SchedulerError> {
        // A flood of items the view cannot take is the socket's fault, and it
        // is closed rather than queued without bound. A front end that honours
        // its credit stops at the same count, so this never fires for it.
        let backlog = self
            .requests
            .get(&stream_id)
            .and_then(|request| request.ws.as_ref())
            .map_or(0, |ws| ws.inbound.len());
        if backlog >= WS_INBOUND_MESSAGES {
            return self.ws_cancel(stream_id, Outcome::WsBacklog);
        }
        let bytes = item.credit();
        let Some(request) = self.requests.get_mut(&stream_id) else {
            return Ok(());
        };
        if u64::from(bytes) > u64::from(request.upload_credit) {
            return self.http_credit_violation(stream_id);
        }
        request.upload_credit -= bytes;
        let mut may_admit = false;
        if let Some(ws) = request.ws.as_mut() {
            ws.inbound.push_back(item);
            may_admit = ws.in_view < WS_VIEW_INFLIGHT;
        }
        // A socket at its in-view limit waits outside the queue: its ack queues it.
        if may_admit && !self.queue.contains(stream_id) {
            self.queue_ws(stream_id);
        }
        Ok(())
    }

    /// Queues one websocket item of `stream_id` under its route's key, in its flow.
    fn queue_ws(&mut self, stream_id: u32) {
        let Some(request) = self.requests.get(&stream_id) else {
            return;
        };
        let route = request.route.map_or(WS_KEY, ws_route_key);
        let flow = request.flow;
        self.queue.push(stream_id, route, flow, Instant::now());
    }

    /// Admits the oldest waiting item of an open stream to its view, as a
    /// `WS_RECV` (a message or a pong), and grants http the window that item used.
    ///
    /// The view owes one `WINDOW` back for it ([`Scheduler::ws_ack`]). While that
    /// many items are unacknowledged the socket is parked: it is not queued, so
    /// the walk never waits on it.
    pub(in crate::scheduler) fn ws_admit(&mut self, stream_id: u32) -> Result<(), SchedulerError> {
        if self.ws_phase(stream_id) != Some(WsPhase::Open) {
            return Ok(());
        }
        // This admission is the entry's turn. The fair walk has already taken it out
        // of the queue, but the FIFO walk has not, so it is taken out here: a socket
        // is queued again only when it has more and its view has room.
        self.queue.remove(stream_id);
        let (item, requeue, view) = {
            let Some(request) = self.requests.get_mut(&stream_id) else {
                return Ok(());
            };
            let view = request.view;
            let Some(ws) = request.ws.as_mut() else {
                return Ok(());
            };
            let Some(item) = ws.inbound.pop_front() else {
                return Ok(());
            };
            // An item with no view to take it is never acknowledged, so it is not counted.
            if view.is_some() {
                ws.in_view += 1;
            }
            let requeue = !ws.inbound.is_empty() && ws.in_view < WS_VIEW_INFLIGHT;
            request.upload_credit = request.upload_credit.saturating_add(item.credit());
            (item, requeue, view)
        };
        if requeue {
            self.queue_ws(stream_id);
        }
        // Every admitted item is granted back, at least one byte: the front end
        // counts these grants to know how many of its items are still waiting.
        let bytes = item.credit();
        if let Some((key, id)) = view {
            self.view_push(key, id, item.into_frame())?;
        }
        self.http_push(stream_id, Frame::Window { bytes })?;
        Ok(())
    }

    /// The view consumed one admitted item of `stream_id`: a `WINDOW` from a
    /// websocket's view is that acknowledgement, one frame per item. It frees one
    /// in-view slot, and a socket that waits at the limit with more items goes
    /// back in the queue. Its `bytes` are not credit: http was granted its window
    /// at admission.
    pub(in crate::scheduler) fn ws_ack(&mut self, stream_id: u32) {
        let Some(ws) = self
            .requests
            .get_mut(&stream_id)
            .and_then(|request| request.ws.as_mut())
        else {
            return;
        };
        ws.in_view = ws.in_view.saturating_sub(1);
        let requeue =
            ws.phase == WsPhase::Open && !ws.inbound.is_empty() && ws.in_view < WS_VIEW_INFLIGHT;
        if requeue && !self.queue.contains(stream_id) {
            self.queue_ws(stream_id);
        }
    }

    /// `WS_OPENED` from http: the client has its `101`, so the socket is open. The
    /// request now reports `101`, and the socket is logged open while it stays so.
    /// An accepting socket becomes open; a view that closed first stays closed, and
    /// its `101` still precedes its close on the wire.
    fn ws_open(&mut self, stream_id: u32) {
        if self.ws_phase(stream_id) == Some(WsPhase::Accepting) {
            self.set_ws_phase(stream_id, WsPhase::Open);
        }
        if let Some(request) = self.requests.get_mut(&stream_id) {
            request.status = SWITCHING_PROTOCOLS;
        }
        self.emit_websocket(stream_id);
    }

    /// The `websocket` line of a socket that just opened (ADR-0018 point 8): its
    /// upgrade's method and path, and its route.
    fn emit_websocket(&mut self, stream_id: u32) {
        let Some(request) = self.requests.get(&stream_id) else {
            return;
        };
        let method = String::from_utf8_lossy(&request.head.method);
        let routed_path = match &request.path_info {
            Some(path_info) => Cow::Borrowed(path_info.as_str()),
            None => String::from_utf8_lossy(path_of_target(&request.head.target)),
        };
        let info = WebSocketOpen::from_target(&*method, &routed_path);
        let mut event = Event::now(Component::Scheduler, EventKind::WebSocket(info))
            .with_request_id(request.request_id.clone());
        if let Some(route) = request.route
            && let Some(route) = self.routes.get(route)
        {
            event = event.with_route(route.name.clone());
        }
        (self.emit)(event);
    }

    /// `WS_DISCONNECT` from http: the stream is over for the view. Nothing queued
    /// is admitted after it, and only the view's `DONE` remains. A socket the client
    /// never had its `101` for is a failed upgrade: it is logged with no status, as
    /// a client that went away.
    fn disconnect(&mut self, stream_id: u32, code: u16) -> Result<(), SchedulerError> {
        let opened = self.ws_opened(stream_id);
        self.set_ws_phase(stream_id, WsPhase::Disconnected);
        self.close_intake(stream_id);
        if !opened && let Some(request) = self.requests.get_mut(&stream_id) {
            request.outcome = Outcome::ClientGone;
        }
        let view = self
            .requests
            .get(&stream_id)
            .and_then(|request| request.view);
        if let Some((key, id)) = view {
            self.view_push(key, id, Frame::WsDisconnect { code })?;
        }
        Ok(())
    }
}
