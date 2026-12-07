//! Requests: the record each one keeps, and the client's cancel, window and credit events.

use super::websocket::{WsPhase, WsStream, TRY_AGAIN_LATER};
use super::*;

/// The parts of a request head the scheduler itself reads.
///
/// The head is not decoded into a [`blastit_frame::ReqHead`]: its payload is
/// forwarded to the view verbatim (see [`Scheduler::begin_raw`]), so only what
/// routing and the `request` event need is kept here. The header list is not
/// among them — the fair-queue flow is resolved once, at admission, from the
/// borrowed head.
pub(super) struct RequestHead {
    /// Request method, verbatim and case-preserved.
    pub(super) method: Vec<u8>,
    /// Request target (origin form, e.g. `/x?y=1`), verbatim.
    pub(super) target: Vec<u8>,
    /// Client address as the front end resolved it (ARCHITECTURE.md §2.4).
    pub(super) remote_addr: String,
}

/// One request, from its `REQ_HEAD` to the `DONE` that releases its slot.
pub(super) struct Request {
    /// http's stream id, for the response frames.
    pub(super) stream_id: u32,
    /// The id reported as `request_id` in events (§8.1).
    pub(super) request_id: String,
    /// The few head fields the scheduler reads; the rest travel to the view in
    /// `raw` untouched.
    pub(super) head: RequestHead,
    /// The request head exactly as http sent it, forwarded to the view with
    /// only its id rewritten. Taken here on dispatch, so the payload is moved,
    /// never copied.
    pub(super) raw: Option<RawFrame>,
    /// The route this request was routed to, if any (`None` for the requests
    /// the scheduler answers itself: health, `400`, `404`).
    pub(super) route: Option<usize>,
    /// Index of the matching path regex in the route (§8.1 `rule`).
    pub(super) rule: Option<u32>,
    /// The routed `PATH_INFO`: decoded and `SCRIPT_NAME`-stripped (§8.1).
    /// `None` when the target could not be decoded at all.
    pub(super) path_info: Option<String>,
    pub(super) arrived: Instant,
    /// Set while the request waits in the admission queue, and while it waits
    /// for the body that finishes it — a `Buffer` body still being collected,
    /// or the `REQ_END` that proves an `AllowEmptyOnly` one empty. Either way
    /// `expire_queue` answers it with `503 queue timeout` once it has waited
    /// [`SchedulerConfig::queue_timeout`]: a queued request whose route's first
    /// view is still starting waits the larger of that and
    /// [`SchedulerConfig::request_timeout`] (see `Scheduler::queue_limit`), or
    /// for ever under [`FirstViewBound::Unbounded`], and the clock restarts
    /// whenever the route goes from no ready view to a ready one.
    pub(super) queued_since: Option<Instant>,
    /// Set once the request is seen queued behind a busy route (`route_busy`). It
    /// sticks: a reload hands the request back after its view has gone, and by then
    /// the route looks idle, so the hand-back keeps the busy limit it was queued under.
    pub(super) busy_queued: bool,
    /// Set when the request was handed to a view; the timeout runs from here.
    pub(super) dispatched_at: Option<Instant>,
    /// `dispatched_at + BLASTIT_REQUEST_TIMEOUT`.
    pub(super) deadline: Option<Instant>,
    pub(super) status: u16,
    pub(super) outcome: Outcome,
    pub(super) bytes_in: u64,
    pub(super) bytes_out: u64,
    /// Body chunks held while the request is queued. Credit bounds them: http
    /// may not send more than [`Request::upload_credit`] allows (§3.1).
    pub(super) body: Vec<Vec<u8>>,
    /// How the body must be handled, decided from the head alone (`R12`, `R16`).
    pub(super) body_plan: BodyPlan,
    /// The status `body_plan` refused with, stored rather than answered on a
    /// route with `[route.static]` (design §4.4): the responder's method/body
    /// gate outranks a codec error on a path it answers, and only a `Forward`
    /// ever answers this.
    #[cfg(feature = "static")]
    pub(super) body_plan_error: Option<u16>,
    /// Whether the request may be dispatched: an `AllowEmptyOnly` or `Buffer`
    /// body sets it only when its `REQ_END` proved the body complete (a
    /// `Buffer` one also transcoded), and a `StreamPassthrough` at its head
    /// (`R12`, `R16`).
    pub(super) body_ready: bool,
    /// The matched mount claims this path and the head passed §9.2 step 0:
    /// `dispatch_static` is what admits it, and no view is involved until the
    /// mount misses and a view matched (§9.2 steps 1–2).
    pub(super) static_pending: bool,
    /// The mount whose root is resolved, kept beside the segments.
    #[cfg(feature = "static")]
    pub(super) static_mount: Option<usize>,
    /// The path below the mount's prefix, split into segments and kept until
    /// `dispatch_static` borrows it for `StaticRoot::resolve`; a queued static
    /// request therefore opens no descriptor (§9.2 step 1).
    pub(super) static_parts: Option<Vec<String>>,
    /// `rewrite::declares_body` for this head: `Request` keeps no header list,
    /// so the one bit the answer needs is taken from the borrowed head.
    #[cfg(feature = "static")]
    pub(super) static_has_body: bool,
    /// The request's `If-None-Match`, for the responder's `304` (design §4.5).
    /// `None` unless a static route asked for it.
    #[cfg(feature = "static")]
    pub(super) static_if_none_match: Option<Vec<u8>>,
    /// The bytes still owed for a static `GET`, from the descriptor the
    /// resolver opened. `Some` only after `StaticRoot::respond` handed it over.
    #[cfg(feature = "static")]
    pub(super) static_body: Option<StaticBody>,
    /// One static read is in flight for this request: its result is what
    /// releases the slot, never a timeout or a cancellation (design §4.6).
    pub(super) pumping: bool,
    /// This request is an unrouted `--learn` request using the single fallback
    /// slot (`R26`, design §4.2 D.2).
    pub(super) learn_fallback: bool,
    /// `REQ_END` arrived.
    pub(super) end_seen: bool,
    /// A `CANCEL` arrived from http.
    pub(super) cancelled: bool,
    /// The view and request id this request was dispatched under.
    pub(super) view: Option<(ViewKey, u32)>,
    /// Dev prototype (#614): a view's `5xx` head and body, held until its end.
    pub(super) held: Option<super::dev_page::Held>,
    /// The fair-queuing flow this request belongs to (D5), when fair queuing
    /// is on. It is resolved once, when the request is admitted, and returned
    /// once, when the request is released.
    pub(super) flow: Option<FlowRef>,
    /// The view's own measurement of what this request cost it (D5), from the
    /// `RESP_END_COST` frame. Untrusted: [`Scheduler::charge`] clamps it
    /// between the view's first frame and the time the scheduler observed, and
    /// ignores it when the view **bailed out** of a `5xx` — a failing view's
    /// report is not evidence. An app's own `500` returned, so its report keeps
    /// the clamp ([`super::charge::answered_a_bailout`]).
    pub(super) report: Option<RequestCost>,
    /// What was charged to the flow for this request, in nanoseconds: the
    /// reported cost clamped between the view's first frame and the observed
    /// time, the observed time when there was no report, or the request's own
    /// wall time when a view bailed out of a `5xx` it had answered (`R19`). This
    /// is the `cost_ns` of the `request` event (§8.1).
    pub(super) charged_ns: u64,
    /// The flow has been charged for this request. Exactly one of the path that
    /// concludes the request and the release does it: the charge is idempotent,
    /// so whichever runs second is a no-op (D5).
    pub(super) charged: bool,
    /// When the response ended — the last byte, the abort or the failure —
    /// which is where `duration_ms` stops even though the event waits for the
    /// `DONE` that carries the cost report (D5).
    pub(super) finished_at: Option<Instant>,
    /// The CPU the view has streamed in `COST` frames for this request, which is
    /// already debited to its flow (ADR-0018).
    pub(super) streamed_cpu_ns: u64,
    /// A `RESP_HEAD` was forwarded to http.
    pub(super) head_sent: bool,
    /// The `RESP_HEAD` http was sent came **from the view**, not from the
    /// scheduler's own `respond`.
    ///
    /// `head_sent` answers "is the response under way"; this answers "did the
    /// view answer this request". They are one and the same for an app's
    /// response and different for every `5xx` the scheduler wrote itself (the
    /// `502` of a dead view, a `504` timeout, a `503` refusal), which is what
    /// [`super::charge::answered_a_bailout`] and [`super::charge::completed_outcome`] have to know: a view
    /// that later bails out of a request the scheduler already answered must
    /// not turn that answer into the `R19` crash bill.
    pub(super) view_answered: bool,
    /// The view's handler bailed out of this request rather than returning
    /// (`DONE`'s `bailed`): a contained `exit()`/`die()`/fatal.
    ///
    /// This is a different fact from the status it may have answered. A `5xx`
    /// an app answers itself (a framework's `500`, a script's
    /// `http_response_code(500)`) is an answer; only this flag is the `R19`
    /// crash that is charged its wall time.
    pub(super) bailed: bool,
    /// The response to http is over (`RESP_END`, `RESP_ABORT` or a status the
    /// scheduler sent itself).
    pub(super) complete: bool,
    /// The `request` event has been emitted.
    pub(super) emitted: bool,
    /// The request passed `BLASTIT_REQUEST_TIMEOUT`.
    pub(super) timed_out: bool,
    /// This request holds one of the global worker slots.
    pub(super) slots: bool,
    /// Request-body bytes http may still send before the view grants more.
    pub(super) upload_credit: u32,
    /// Response-body bytes the view may still send before http grants more.
    pub(super) download_credit: u32,
    /// The websocket state of an upgrade (ADR-0018 point 8); `None` for every
    /// other request.
    pub(super) ws: Option<WsStream>,
}

impl Request {
    /// A request that has just arrived: routed and admitted later, and holding
    /// only the raw frame it is forwarded with (see [`Scheduler::begin_raw`]).
    pub(super) fn new(
        stream_id: u32,
        request_id: String,
        head: RequestHead,
        raw: RawFrame,
        arrived: Instant,
    ) -> Self {
        Self {
            stream_id,
            request_id,
            head,
            raw: Some(raw),
            route: None,
            rule: None,
            path_info: None,
            arrived,
            queued_since: None,
            busy_queued: false,
            dispatched_at: None,
            deadline: None,
            status: 0,
            outcome: Outcome::Ok,
            bytes_in: 0,
            bytes_out: 0,
            body: Vec::new(),
            body_plan: BodyPlan::AllowEmptyOnly,
            #[cfg(feature = "static")]
            body_plan_error: None,
            body_ready: true,
            static_pending: false,
            #[cfg(feature = "static")]
            static_mount: None,
            static_parts: None,
            #[cfg(feature = "static")]
            static_has_body: false,
            #[cfg(feature = "static")]
            static_if_none_match: None,
            #[cfg(feature = "static")]
            static_body: None,
            pumping: false,
            learn_fallback: false,
            end_seen: false,
            cancelled: false,
            view: None,
            held: None,
            flow: None,
            report: None,
            charged_ns: 0,
            charged: false,
            finished_at: None,
            streamed_cpu_ns: 0,
            head_sent: false,
            view_answered: false,
            bailed: false,
            complete: false,
            emitted: false,
            timed_out: false,
            slots: false,
            upload_credit: INITIAL_WINDOW,
            download_credit: INITIAL_WINDOW,
            ws: None,
        }
    }
}

impl Scheduler {
    /// The client went away (§3.2): forward `CANCEL` and keep the slot.
    ///
    /// The request reports the status it had reached — `0` when the response
    /// never started — with the `client_gone` outcome (§8.1).
    pub(super) fn client_cancel(&mut self, stream_id: u32) -> Result<(), SchedulerError> {
        let Some(request) = self.requests.get(&stream_id) else {
            self.dropped += 1;
            return Ok(());
        };
        if request.complete {
            return Ok(());
        }
        let view = request.view;
        if let Some((key, id)) = view {
            self.cancel_at_view(stream_id, key, id)?;
        }
        if let Some(request) = self.requests.get_mut(&stream_id) {
            request.cancelled = true;
            request.outcome = Outcome::ClientGone;
            request.complete = true;
        }
        self.mark_finished(stream_id);
        // The response ends here, so its span is final: charge before the event
        // that reports it. The fair-queue debit lands here, while
        // the slot is still held to the view's `DONE`, not at the later
        // release: the span billed is the request's own and the debit belongs
        // to the charge ([`Scheduler::charge`]). `charge` is
        // idempotent, so that `DONE` charges nothing more.
        self.charge(stream_id);
        self.emit_request(stream_id);
        if view.is_none() {
            // Never dispatched: it leaves the queue, and no slot was ever held.
            // A static read that is still parked keeps both the slot and the
            // descriptor until it returns (design §4.6).
            if self.static_read_parked(stream_id) {
                return Ok(());
            }
            self.release_static_slot(stream_id);
            self.release(stream_id);
        }
        Ok(())
    }

    /// Tells a view its request is over because the client went away. An accepted
    /// socket's view gets `WS_DISCONNECT 1013`, the final frame of its stream, and
    /// nothing else follows it (ADR-0018 point 8); any other request gets `CANCEL`.
    /// A refusal in flight gets `CANCEL` too: the view may have forgotten its stream
    /// already, where `CANCEL` is a no-op and a `WS_DISCONNECT` is a fault.
    fn cancel_at_view(
        &mut self,
        stream_id: u32,
        key: ViewKey,
        id: u32,
    ) -> Result<(), SchedulerError> {
        match self.ws_phase(stream_id) {
            None | Some(WsPhase::Refused) => self.view_push(key, id, Frame::Cancel),
            // Already told, or ended by the scheduler: the view heard enough.
            Some(WsPhase::Disconnected | WsPhase::Ended) => Ok(()),
            Some(_) => {
                self.set_ws_phase(stream_id, WsPhase::Ended);
                self.close_intake(stream_id);
                self.view_push(
                    key,
                    id,
                    Frame::WsDisconnect {
                        code: TRY_AGAIN_LATER,
                    },
                )
            }
        }
    }

    /// http granted the stream more response-body credit (§3.1): the view gets
    /// to send that much more.
    ///
    /// A static answer has no view to tell: the credit is what the pump was
    /// waiting for, so it is woken directly.
    pub(super) fn client_window(
        &mut self,
        stream_id: u32,
        bytes: u32,
    ) -> Result<(), SchedulerError> {
        let Some(request) = self.requests.get(&stream_id) else {
            self.dropped += 1;
            return Ok(());
        };
        if request.complete {
            return Ok(());
        }
        let view = request.view;
        if let Some(request) = self.requests.get_mut(&stream_id) {
            request.download_credit = request.download_credit.saturating_add(bytes);
        }
        match view {
            Some((key, id)) => self.view_push(key, id, Frame::Window { bytes }),
            None => self.pump_static(stream_id),
        }
    }

    /// http sent more request-body bytes than its credit allowed (§3.1): the
    /// stream is failed on both sides.
    pub(super) fn http_credit_violation(&mut self, stream_id: u32) -> Result<(), SchedulerError> {
        let view = self
            .requests
            .get(&stream_id)
            .and_then(|request| request.view);
        if let Some((key, id)) = view {
            self.view_push(key, id, Frame::Cancel)?;
        }
        self.fail_request(stream_id, Outcome::ViewDied, 502)?;
        // The stream is over on both sides: http stops reading this client's
        // socket for a stream the scheduler will not answer.
        self.http_push(stream_id, Frame::Cancel)
    }
}
