//! The frames a view sends back: its `DONE`, its response frames and its `WINDOW` credit.

use super::charge::{a_done_may_relabel_a_completed_5xx, completed_outcome};
use super::*;

impl Scheduler {
    // ----------------------------------------------------------- view frames
    /// `DONE` from a view: the thread exited, so the slot is free (§2.4).
    ///
    /// A `DONE` that arrives twice releases the slot the first time and is
    /// counted as dropped the second (`release` removed the dispatch entry). One
    /// that arrives for a request the scheduler already completed — its `504`,
    /// its `502`, a cancellation, or the `5xx` it held back for exactly this
    /// frame — still frees the slot; the only thing it can change is the label
    /// of a `5xx` the view itself answered
    /// ([`a_done_may_relabel_a_completed_5xx`]).
    ///
    /// This frame is also the only one that says whether the handler
    /// **returned** or did not, so a `5xx` a view answered is labelled and
    /// charged here rather than at its `RESP_END` (see [`Scheduler::view_end`]).
    /// `view_died` stays what the events crate says it is — the view process
    /// died mid-request — and a `5xx` a view **completed** is never that: it is
    /// `ok` when its handler returned, and `bailed` when it did not (it bailed
    /// out, or it threw and was answered `500`, `DONE { Errored }`).
    pub(super) fn view_done(
        &mut self,
        key: ViewKey,
        id: u32,
        outcome: DoneOutcome,
    ) -> Result<(), SchedulerError> {
        // A `DONE { Bailed }` the worker sends to conclude its **own** request
        // retires it: the handler never returned, so the runtime retires the
        // process after that request, and the pump between this frame and the
        // close must grow a replacement for the queue instead of dispatching
        // into it.
        //
        // A `DONE { Bailed }` for a request the scheduler already answered
        // itself is `LateDone`'s shape: its slot was freed by that
        // answer, and the worker's fate is the ordered close's business, so the
        // route still dispatches to it. Two things narrow the mark to the first
        // shape, and neither is a policy this frame could widen:
        //
        // * the early return just below — no dispatch entry, no mark — which is
        //   what a `DONE` arriving after `release` hits (a repeated `DONE`, or a
        //   request the scheduler answered and let go); and
        // * the `!timed_out && !cancelled` guard below, which is what a cancel
        //   or a timeout of a *dispatched* request hits: `release` has not run
        //   yet (it runs at the bottom of this function, because the view keeps
        //   its slot until its `DONE`), so the entry is still there and that
        //   guard is the only thing that speaks.
        //
        // So a client disconnect during a handler that bails is **not**
        // covered: the worker still retires (`crates/blastit-view-php/src/worker.rs`
        // sets `worker.bailed |= retire` and `recycle` acts on it), but its
        // `DONE` is forced to `Aborted` for the cancelled stream (`if
        // io.cancelled`), `cancelled` is set, and no mark is made. Such a
        // worker is bounded only by `expire_exited_views`, one `request_timeout`
        // after its channel closes, instead of at the next dispatch. The fix is
        // for the transport to say it is retiring — an explicit `RETIRING`
        // frame rather than an outcome the scheduler has to infer — which is a
        // protocol change and belongs to its own node.
        let Some(&stream_id) = self.dispatch.get(&(key, id)) else {
            self.dropped += 1;
            return Ok(());
        };
        let (complete, head_sent, view_answered, cancelled, timed_out, status) =
            match self.requests.get(&stream_id) {
                Some(request) => (
                    request.complete,
                    request.head_sent,
                    request.view_answered,
                    request.cancelled,
                    request.timed_out,
                    request.status,
                ),
                None => return Ok(()),
            };
        if outcome == DoneOutcome::Bailed && !timed_out && !cancelled {
            self.view_retiring(key);
        }
        if matches!(
            self.ws_phase(stream_id),
            Some(WsPhase::Closed | WsPhase::Disconnected | WsPhase::Ended)
        ) {
            // A websocket that closed or disconnected has nothing left to answer:
            // its `DONE` only frees the slot (ADR-0018 point 8).
            self.release(stream_id);
            return Ok(());
        }
        let bailed = outcome == DoneOutcome::Bailed;
        if !complete {
            match outcome {
                DoneOutcome::Completed | DoneOutcome::Bailed if head_sent => {
                    // The thread finished; only its `RESP_END` is missing.
                    self.http_push(stream_id, Frame::RespEnd)?;
                    if let Some(request) = self.requests.get_mut(&stream_id) {
                        request.complete = true;
                        request.bailed = bailed;
                        if !request.cancelled {
                            request.outcome =
                                completed_outcome(view_answered, request.status, outcome);
                        }
                    }
                    self.mark_finished(stream_id);
                }
                DoneOutcome::Completed | DoneOutcome::Bailed | DoneOutcome::Errored => {
                    self.fail_request(stream_id, Outcome::ViewDied, 502)?;
                }
                DoneOutcome::Aborted => {
                    let outcome = if cancelled {
                        Outcome::ClientGone
                    } else {
                        Outcome::ViewDied
                    };
                    let status = if head_sent { status } else { 502 };
                    self.fail_request(stream_id, outcome, status)?;
                }
            }
        } else if let Some(request) = self.requests.get_mut(&stream_id) {
            // A completed `5xx` was held back for this frame: whether the
            // handler returned (the app's own failure, an answer), bailed (the
            // `R19` crash) or threw (`DONE { Errored }`, `bailed` without the
            // crash) is a fact only `DONE` carries. Only `Bailed` sets the
            // crash flag: a thrown handler keeps its worker and its bill.
            //
            // A response `RESP_ABORT` already cut is `view_died` whatever its
            // status: the `DONE` after the cut says how the handler ended, not how
            // the client was answered, so it never relabels that. The `bailed` flag is
            // still the `DONE`'s to set, cut or not: a `5xx` cut after its head and
            // then bailed out of is the `R19` crash, and `release` bills it from that.
            request.bailed = bailed;
            if request.outcome != Outcome::ViewDied
                && a_done_may_relabel_a_completed_5xx(
                    request.view_answered,
                    request.cancelled,
                    request.status,
                )
            {
                request.outcome = completed_outcome(request.view_answered, request.status, outcome);
            }
        }
        // `release` is what charges the request and emits its event, so a `5xx`
        // is billed exactly once, with the label this frame decided.
        self.release(stream_id);
        Ok(())
    }

    /// `RESP_HEAD` from a view. On a websocket, only the head that refuses the
    /// upgrade before accept is an answer: any other head breaks the order
    /// (ADR-0018 point 8).
    pub(super) fn view_head(
        &mut self,
        key: ViewKey,
        id: u32,
        head: RespHead,
    ) -> Result<(), SchedulerError> {
        let Some(&stream_id) = self.dispatch.get(&(key, id)) else {
            self.dropped += 1;
            return Ok(());
        };
        match self.ws_phase(stream_id) {
            None => self.forward_head(stream_id, head),
            Some(WsPhase::Connecting) => self.ws_refusal(key, id, head),
            Some(_) => self.ws_violation(key, id),
        }
    }

    /// Whether a response frame from a view may reach http on `stream_id`: a plain
    /// request's, or the response of a websocket it refused before accept.
    fn response_frame_allowed(&self, stream_id: u32) -> bool {
        matches!(self.ws_phase(stream_id), None | Some(WsPhase::Refused))
    }

    /// Forwards a view's head to http, once per stream.
    pub(super) fn forward_head(
        &mut self,
        stream_id: u32,
        head: RespHead,
    ) -> Result<(), SchedulerError> {
        let forward = match self.requests.get(&stream_id) {
            Some(request) => !request.complete && !request.head_sent,
            None => false,
        };
        if !forward {
            return Ok(());
        }
        if let Some(request) = self.requests.get_mut(&stream_id) {
            request.status = head.status;
            request.head_sent = true;
            // The status a `DONE` may label this response with came from the
            // view itself, which is a different fact from "a head went out":
            // the scheduler's own `5xx` must not become `bailed`.
            request.view_answered = true;
        }
        self.http_push(stream_id, Frame::RespHead(head))
    }

    /// `RESP_BODY` from a view, which may not exceed the credit http granted.
    pub(super) fn view_body(
        &mut self,
        key: ViewKey,
        id: u32,
        body: Vec<u8>,
    ) -> Result<(), SchedulerError> {
        let Some(&stream_id) = self.dispatch.get(&(key, id)) else {
            self.dropped += 1;
            return Ok(());
        };
        if !self.response_frame_allowed(stream_id) {
            return self.ws_violation(key, id);
        }
        let (forward, credit) = match self.requests.get(&stream_id) {
            Some(request) => (
                !request.complete && request.head_sent,
                request.download_credit,
            ),
            None => (false, 0),
        };
        if !forward {
            return Ok(());
        }
        if body.len() as u64 > credit as u64 {
            // The view sent more than http allowed (§3.1): recycle it.
            return self.retire(key, RetireReason::Other(CREDIT_OVERFLOW.to_string()));
        }
        if let Some(request) = self.requests.get_mut(&stream_id) {
            request.download_credit -= body.len() as u32;
            request.bytes_out += body.len() as u64;
        }
        self.http_push(stream_id, Frame::RespBody(body))
    }

    /// `RESP_END` from a view: the response is complete, the slot is not.
    ///
    /// `cost` is the view's end report for this request (D5) when it sent one.
    /// Its `cpu_ns` is the view's total CPU for the request, `COST` frames
    /// included, and its `wall_ns` is the view's wall time, which is never
    /// debited. It is untrusted, so [`Scheduler::charge`] caps the CPU at the
    /// wall time the scheduler observed and debits only the part its `COST`
    /// frames did not already.
    ///
    /// A response that streams is charged here, when its stream ends, which is
    /// exactly when the report arrives — **unless** the view answered a `5xx`
    /// . That one response is finalized at its `DONE`, one frame
    /// later on the same channel, because the status cannot say whether the
    /// handler returned (the app's own failure, an answer) or bailed (`R19`'s
    /// crash). [`Scheduler::release`] is what charges and emits it, and the
    /// paths that reach it are exact: the request's `DONE`, or the
    /// ordered close of the view's channel — which is also how a
    /// `stuck_threads` retire ends, because a retire drops that channel
    /// ([`Scheduler::retire`]). A live view that simply loses that one frame
    /// holds the request — and its event — until one of those happens:
    /// `client_cancel` returns early on a completed request and
    /// `expire_requests` only marks it overdue (the `stuck_threads` retire that
    /// may follow ends it through the close).
    pub(super) fn view_end(
        &mut self,
        key: ViewKey,
        id: u32,
        cost: Option<RequestCost>,
    ) -> Result<(), SchedulerError> {
        let Some(&stream_id) = self.dispatch.get(&(key, id)) else {
            self.dropped += 1;
            return Ok(());
        };
        if !self.response_frame_allowed(stream_id) {
            return self.ws_violation(key, id);
        }
        let forward = match self.requests.get(&stream_id) {
            Some(request) => !request.complete && request.head_sent,
            None => false,
        };
        if !forward {
            return Ok(());
        }
        self.http_push(stream_id, Frame::RespEnd)?;
        let mut deferred = false;
        if let Some(request) = self.requests.get_mut(&stream_id) {
            request.complete = true;
            if !request.cancelled {
                // Anything below a `5xx` is an answer: the view produced a
                // complete response, and the status says the rest.
                deferred = request.status >= 500;
                if !deferred {
                    request.outcome = Outcome::Ok;
                }
            }
        }
        self.mark_finished(stream_id);
        // D5: the response's last byte is where a request's cost is fixed. The
        // view's CPU report, when it sent one, is what the close debits; when
        // it did not, nothing further is debited. The event then carries what
        // was actually charged, and the flow is behind the others before its
        // thread even exits. Every path that concludes a request charges before
        // it emits. [`Scheduler::release`] only charges a request that reaches
        // it uncharged: a deferred `5xx` once its `DONE` labels it or its view's
        // channel closes first, and a `DONE` for a response whose head is out
        // but whose `RESP_END` never came ([`Scheduler::view_done`]).
        if let Some(cost) = cost
            && let Some(request) = self.requests.get_mut(&stream_id)
        {
            request.report = Some(cost);
        }
        if !deferred {
            self.charge(stream_id);
            self.emit_request(stream_id);
        }
        Ok(())
    }

    /// `RESP_ABORT` from a view: the thread gave up, with or without a head.
    ///
    /// This is the runtime's own failure — a transport error, a WSGI callable
    /// that raised before answering — not a handler that bailed after answering
    /// (that one is `DONE`'s `bailed`). §8.1's outcomes have no "the
    /// app raised", so it is reported as `view_died`, the same as a process that
    /// went away mid-response.
    pub(super) fn view_abort(
        &mut self,
        key: ViewKey,
        id: u32,
        reason: &str,
    ) -> Result<(), SchedulerError> {
        let Some(&stream_id) = self.dispatch.get(&(key, id)) else {
            self.dropped += 1;
            return Ok(());
        };
        let (head_sent, deferred) = match self.requests.get(&stream_id) {
            Some(request) if !request.complete => (
                request.head_sent,
                // A `5xx` the view answered is charged where its `DONE` labels it, as
                // `view_end` defers it: a `DONE { Bailed }` after this cut is `R19`'s
                // crash, and its bill needs the `bailed` flag that only `DONE` carries.
                request.view_answered && request.status >= 500 && !request.cancelled,
            ),
            _ => return Ok(()),
        };
        if head_sent {
            self.http_push(
                stream_id,
                Frame::RespAbort {
                    reason: reason.to_string(),
                },
            )?;
        } else {
            self.respond(stream_id, 502, "Bad Gateway", "bad gateway\n", None)?;
        }
        if let Some(request) = self.requests.get_mut(&stream_id) {
            request.complete = true;
            request.outcome = Outcome::ViewDied;
        }
        self.mark_finished(stream_id);
        if deferred {
            // The request stays dispatched until its `DONE` (`view_done`), or the
            // view's exit (`view_gone`), releases it: `release` charges and emits it
            // then, once, with the `bailed` flag that frame carries.
            return Ok(());
        }
        // A `502` the scheduler wrote for a view that aborted, or a cut the view
        // answered without a `5xx`: the span is final, so its event carries the charge.
        self.charge(stream_id);
        self.emit_request(stream_id);
        Ok(())
    }

    /// `WINDOW` from a view: the app consumed that much of the request body,
    /// which extends the credit http may send under (§3.1).
    ///
    /// On a websocket it is the acknowledgement of one admitted message instead
    /// ([`Scheduler::ws_ack`]): http's window was granted at admission, so the
    /// frame neither extends it nor reaches http.
    pub(super) fn view_window(
        &mut self,
        key: ViewKey,
        id: u32,
        bytes: u32,
    ) -> Result<(), SchedulerError> {
        let Some(&stream_id) = self.dispatch.get(&(key, id)) else {
            self.dropped += 1;
            return Ok(());
        };
        if self.ws_phase(stream_id).is_some() {
            self.ws_ack(stream_id);
            return Ok(());
        }
        match self.requests.get(&stream_id) {
            Some(request) if !request.complete => {}
            _ => return Ok(()),
        }
        if let Some(request) = self.requests.get_mut(&stream_id) {
            request.upload_credit = request.upload_credit.saturating_add(bytes);
        }
        self.http_push(stream_id, Frame::Window { bytes })
    }
}
