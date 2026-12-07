//! The drain of open websockets: `SIGTERM` ends every socket `1001` (ADR-0018
//! point 8).
//!
//! The supervisor's `DRAIN` reaches the scheduler, and the scheduler is the only
//! process that knows which sockets are open. Each open one is ended through the
//! same close path a `1013` uses ([`Scheduler::ws_end`]). The scheduler then does
//! not return until http has reported every such socket's `WS_DISCONNECT`, which
//! http sends only after its close has been written to the client. The supervisor
//! sends `SIGTERM` to the rest once the scheduler is gone, so a socket that was
//! still open then would be cut with no close at all.

use super::super::*;
use super::{GOING_AWAY, GOING_AWAY_REASON, WsPhase};

impl Scheduler {
    /// Ends every open socket for a drain. An open socket, or one still waiting for
    /// its `WS_OPENED`, gets `1001` to http and `WS_DISCONNECT 1001` to its view
    /// ([`Scheduler::drain_socket`]). A socket that http already closed, and is
    /// waiting for the client's reply, only waits: its close went out already.
    /// Called when `DRAIN` arrives.
    pub(in crate::scheduler) fn ws_drain(&mut self) -> Result<(), SchedulerError> {
        let streams: Vec<(u32, WsPhase)> = self
            .requests
            .values()
            .filter_map(|request| {
                let phase = request.ws.as_ref()?.phase;
                matches!(phase, WsPhase::Accepting | WsPhase::Open | WsPhase::Closed)
                    .then_some((request.stream_id, phase))
            })
            .collect();
        for (stream_id, phase) in streams {
            if matches!(phase, WsPhase::Accepting | WsPhase::Open) {
                self.drain_socket(stream_id)?;
            } else {
                self.ws_closing.insert(stream_id);
            }
        }
        Ok(())
    }

    /// Ends one accepted socket for the drain, and records that http still owes
    /// its `WS_DISCONNECT`. A socket accepted after the drain began is ended this
    /// way too, from [`Scheduler::ws_accept`].
    pub(in crate::scheduler) fn drain_socket(
        &mut self,
        stream_id: u32,
    ) -> Result<(), SchedulerError> {
        self.ws_end(stream_id, GOING_AWAY, GOING_AWAY_REASON, Outcome::Ok)?;
        self.ws_closing.insert(stream_id);
        Ok(())
    }
}
