//! Sockets whose flow sits at its debt cap while another request or another
//! socket's message waits (ADR-0018 point 7). Such a socket is closed `1013` with the reason
//! [`TRY_AGAIN_REASON`](super::TRY_AGAIN_REASON), and its view learns it with
//! `WS_DISCONNECT 1013`.
//!
//! There is no queue-timeout arm for messages. A queued `WS_RECV` is admitted by
//! the first pump after it arrives whose view is up, or, at the view's in-flight
//! limit, by the pump after the view's next `WINDOW`; an open socket whose view
//! goes away is abandoned by `view_gone`, so no message waits long enough on the
//! wire to time out. The request queue's `BLASTIT_QUEUE_TIMEOUT` still applies to
//! requests, which answer `503`.

use blastit_frame::WsOutput;

use super::super::*;
use super::{TRY_AGAIN_LATER, TRY_AGAIN_REASON, WsPhase};

impl Scheduler {
    /// Ends every open socket that has a message waiting while its flow sits at
    /// `-BLASTIT_FQ_MAX_DEBT` and another request, or another socket's message, waits
    /// too. That flow has spent its whole debt cap, and its waiting message must not
    /// hold the queue behind it. The other flows keep their sockets.
    pub(in crate::scheduler) fn expire_ws(&mut self) -> Result<(), SchedulerError> {
        let Some(fair) = self.queue.fair() else {
            return Ok(());
        };
        // A socket with a message waiting is one queue entry, unless it is parked at
        // its in-view limit: then it waits outside the queue and still counts. More
        // than one waiting entry means another request, or another socket's message,
        // is waiting.
        let waiting = self.queue.len();
        let contended = waiting > 1 || waiting + self.parked_sockets() > 1;
        if !contended {
            return Ok(());
        }
        let doomed: Vec<u32> = self
            .requests
            .values()
            .filter(|request| {
                let has_message = request.ws.as_ref().is_some_and(|ws| !ws.inbound.is_empty());
                has_message && request.flow.is_some_and(|flow| fair.at_debt_floor(&flow))
            })
            .map(|request| request.stream_id)
            .collect();
        for stream_id in doomed {
            self.ws_cancel(stream_id, Outcome::DebtCap)?;
        }
        Ok(())
    }

    /// How many sockets have a message waiting and are not in the queue: they sit
    /// at their in-view limit, and [`Scheduler::ws_ack`] queues them again.
    fn parked_sockets(&self) -> usize {
        self.requests
            .values()
            .filter(|request| {
                request.ws.as_ref().is_some_and(|ws| !ws.inbound.is_empty())
                    && !self.queue.contains(request.stream_id)
            })
            .count()
    }

    /// Ends an open socket the scheduler stops serving because it cannot serve
    /// it now: close `1013` to http, `WS_DISCONNECT 1013` to its view ([`ws_end`]).
    pub(in crate::scheduler) fn ws_cancel(
        &mut self,
        stream_id: u32,
        outcome: Outcome,
    ) -> Result<(), SchedulerError> {
        self.ws_end(stream_id, TRY_AGAIN_LATER, TRY_AGAIN_REASON, outcome)
    }

    /// Ends an open socket with `code` and `reason`: the close goes to http, and
    /// `WS_DISCONNECT` with the same code to its view, and the CPU it spent so
    /// far is charged. Its waiting messages are dropped, so nothing more reaches
    /// the view. The view's own `COST` and `DONE` then free the slot, and later
    /// `COST` is ignored. Every ending of a socket by the scheduler goes through
    /// here, so the close and the view's notice cannot diverge.
    pub(in crate::scheduler) fn ws_end(
        &mut self,
        stream_id: u32,
        code: u16,
        reason: &str,
        outcome: Outcome,
    ) -> Result<(), SchedulerError> {
        let view = self
            .requests
            .get(&stream_id)
            .and_then(|request| request.view);
        self.http_push(
            stream_id,
            Frame::WsSend(WsOutput::Close {
                code,
                reason: reason.to_string(),
            }),
        )?;
        self.set_ws_phase(stream_id, WsPhase::Ended);
        self.close_intake(stream_id);
        if let Some((key, id)) = view {
            self.view_push(key, id, Frame::WsDisconnect { code })?;
        }
        if let Some(request) = self.requests.get_mut(&stream_id) {
            request.complete = true;
            request.outcome = outcome;
        }
        self.mark_finished(stream_id);
        self.charge(stream_id);
        self.emit_request(stream_id);
        Ok(())
    }
}
