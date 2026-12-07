//! Responses the scheduler writes itself, and the release of a request's slot.

use super::*;

impl Scheduler {
    /// Sends a small `text/plain` response the scheduler wrote itself.
    ///
    /// `retry_after` is §8's `Retry-After` in seconds, which every `503` the
    /// scheduler writes carries: a client that is turned away because the
    /// server is busy should be told when to come back, and §2.4's queue
    /// timeout is the number the server can actually promise.
    pub(super) fn respond(
        &mut self,
        stream_id: u32,
        status: u16,
        reason: &str,
        body: &str,
        retry_after: Option<u64>,
    ) -> Result<(), SchedulerError> {
        self.respond_with(stream_id, status, reason, body, retry_after, &[])
    }

    /// [`Scheduler::respond`], with headers the caller adds after the two the
    /// canned answers always carry.
    ///
    /// The static refusals are the one caller: `Allow` on the `405`, and
    /// `Cache-Control: no-store` on all four (design §4.4). The app path passes
    /// no extra header, so its bytes are unchanged.
    pub(super) fn respond_with(
        &mut self,
        stream_id: u32,
        status: u16,
        reason: &str,
        body: &str,
        retry_after: Option<u64>,
        extra: &[(&[u8], &[u8])],
    ) -> Result<(), SchedulerError> {
        let mut headers = vec![
            (
                b"Content-Type".to_vec(),
                b"text/plain; charset=utf-8".to_vec(),
            ),
            (
                b"Content-Length".to_vec(),
                body.len().to_string().into_bytes(),
            ),
        ];
        if let Some(seconds) = retry_after {
            headers.push((b"Retry-After".to_vec(), seconds.to_string().into_bytes()));
        }
        for (name, value) in extra {
            headers.push((name.to_vec(), value.to_vec()));
        }
        let head = RespHead {
            status,
            reason: reason.as_bytes().to_vec(),
            headers,
        };
        self.http_push(stream_id, Frame::RespHead(head))?;
        if !body.is_empty() {
            self.http_push(stream_id, Frame::RespBody(body.as_bytes().to_vec()))?;
        }
        self.http_push(stream_id, Frame::RespEnd)?;
        if let Some(request) = self.requests.get_mut(&stream_id) {
            request.head_sent = true;
            request.status = status;
            request.bytes_out = body.len() as u64;
        }
        self.mark_finished(stream_id);
        Ok(())
    }

    /// Records where the response ended, which is where `duration_ms` stops
    /// (§8.1) even though the `request` event may wait for the view's `DONE`.
    pub(super) fn mark_finished(&mut self, stream_id: u32) {
        if let Some(request) = self.requests.get_mut(&stream_id)
            && request.finished_at.is_none()
        {
            request.finished_at = Some(Instant::now());
        }
    }

    /// Answers a request the scheduler refused, and logs it.
    pub(super) fn reject(
        &mut self,
        stream_id: u32,
        status: u16,
        reason: &str,
        body: &str,
        outcome: Outcome,
        retry_after: Option<u64>,
    ) -> Result<(), SchedulerError> {
        self.respond(stream_id, status, reason, body, retry_after)?;
        if let Some(request) = self.requests.get_mut(&stream_id) {
            request.outcome = outcome;
            request.complete = true;
        }
        self.mark_finished(stream_id);
        // Charge before the event that reports the charge: a
        // scheduler-written answer is complete here, so this span is final and
        // the event must not say `cost_ns: 0`.
        self.charge(stream_id);
        self.emit_request(stream_id);
        self.release(stream_id);
        Ok(())
    }

    /// Answers a request whose body the route will not take, cancelling a view
    /// that may already have seen the head (`R12`, `R14`, `R15`).
    ///
    /// The view keeps its slot until its `DONE` arrives, exactly as a client
    /// cancellation does: the response is over, but the thread is still alive.
    pub(super) fn refuse_body(
        &mut self,
        stream_id: u32,
        status: u16,
    ) -> Result<(), SchedulerError> {
        let view = self
            .requests
            .get(&stream_id)
            .and_then(|request| request.view);
        if let Some((key, id)) = view {
            self.view_push(key, id, Frame::Cancel)?;
        }
        let (reason, body) = canned(status);
        self.respond(stream_id, status, reason, body, None)?;
        if let Some(request) = self.requests.get_mut(&stream_id) {
            request.complete = true;
            request.outcome = Outcome::Unmatched;
        }
        self.mark_finished(stream_id);
        // The response is over, so its span is final here even though the slot
        // is not: charge and emit now . The fair-queue debit lands
        // at this refusal, not at the `DONE` that frees the slot
        // ([`Scheduler::charge`]).
        self.charge(stream_id);
        self.emit_request(stream_id);
        if view.is_none() {
            self.release(stream_id);
        }
        Ok(())
    }

    /// Marks an answer the scheduler just wrote as complete, and logs it.
    pub(super) fn finish_immediately(
        &mut self,
        stream_id: u32,
        outcome: Outcome,
    ) -> Result<(), SchedulerError> {
        if let Some(request) = self.requests.get_mut(&stream_id) {
            request.outcome = outcome;
            request.complete = true;
        }
        self.mark_finished(stream_id);
        // The span is final here, so the event carries it.
        self.charge(stream_id);
        self.emit_request(stream_id);
        self.release(stream_id);
        Ok(())
    }

    /// Fails a request to http: a `502` when nothing was sent yet, a
    /// `RESP_ABORT` once the head is out.
    pub(super) fn fail_request(
        &mut self,
        stream_id: u32,
        outcome: Outcome,
        status: u16,
    ) -> Result<(), SchedulerError> {
        self.fail_request_retry(stream_id, outcome, status, None)
    }

    /// [`Scheduler::fail_request`], with the `Retry-After` its `503` carries
    /// when no head is out yet (the debt-floor cut, `debt_cap.rs`).
    pub(super) fn fail_request_retry(
        &mut self,
        stream_id: u32,
        outcome: Outcome,
        status: u16,
        retry_after: Option<u64>,
    ) -> Result<(), SchedulerError> {
        let (head_sent, complete) = match self.requests.get(&stream_id) {
            Some(request) => (request.head_sent, request.complete),
            None => return Ok(()),
        };
        if complete {
            return Ok(());
        }
        if self.ws_accepted(stream_id) {
            return self.ws_abandon(stream_id, outcome);
        }
        if head_sent {
            self.note_started_unreplaceable(stream_id);
            self.http_push(
                stream_id,
                Frame::RespAbort {
                    reason: outcome.as_str().to_string(),
                },
            )?;
        } else {
            self.drop_held(stream_id);
            let (reason, body) = canned(status);
            // A `502` is not a `503`: the server is not busy, the view died.
            self.respond_5xx(
                stream_id,
                status,
                reason,
                body,
                retry_after,
                super::dev_page::Cause::ViewDied,
            )?;
        }
        if let Some(request) = self.requests.get_mut(&stream_id) {
            request.complete = true;
            request.outcome = outcome;
        }
        self.mark_finished(stream_id);
        // The scheduler wrote this answer; charge the span it held a worker for
        // before the event reports it . A request that died with its
        // view still keeps the dispatch→completion rule: no view answered it.
        self.charge(stream_id);
        self.emit_request(stream_id);
        Ok(())
    }

    /// Releases a request: its worker slot, its view id and its memory.
    pub(super) fn release(&mut self, stream_id: u32) {
        self.charge(stream_id);
        self.emit_request(stream_id);
        let Some(request) = self.requests.remove(&stream_id) else {
            return;
        };
        if let Some((key, id)) = request.view {
            self.dispatch.remove(&(key, id));
            if let Some(view) = self.view_mut(key) {
                view.inflight = view.inflight.saturating_sub(1);
                if view.inflight == 0 {
                    view.idle_since = Some(Instant::now());
                }
            }
        }
        if request.slots {
            self.slots = self.slots.saturating_sub(1);
        }
        self.queue.remove(stream_id);
        if request.learn_fallback {
            // The single `--learn` slot is free again; `pump` starts the next
            // unrouted request right after this event.
            self.learn_fallback_busy = false;
        }
        if let Some(flow) = request.flow {
            self.queue.release_flow(flow, Instant::now());
        }
    }

    /// Hands a static admission slot back, once.
    ///
    /// The only place `slots` is decremented for a static answer. `false` when
    /// the request holds no slot, or when a read is still parked on it: the
    /// read result owns the transition then, so a timeout or a cancellation can
    /// never free a descriptor that is still in use (design §4.6).
    pub(super) fn release_static_slot(&mut self, stream_id: u32) -> bool {
        let Some(request) = self.requests.get_mut(&stream_id) else {
            return false;
        };
        if !slot_releasable(request.slots, request.pumping) {
            return false;
        }
        request.slots = false;
        self.slots = self.slots.saturating_sub(1);
        true
    }

    /// Answers a request the static responder refused (design §4.4).
    ///
    /// The one helper for all four refusals: `canned` supplies the reason and
    /// body, `Allow` is added only for the `405` the caller chose (with its one
    /// value, `GET, HEAD`), and `Cache-Control: no-store` is added to every one
    /// of them.
    pub(super) fn refuse_static(
        &mut self,
        stream_id: u32,
        status: u16,
        allow: Option<&[u8]>,
    ) -> Result<(), SchedulerError> {
        // The slot goes back before the status is written, so the answer never
        // holds admission capacity while it is being framed.
        self.release_static_slot(stream_id);
        let (reason, body) = canned(status);
        let mut extra: Vec<(&[u8], &[u8])> = Vec::with_capacity(2);
        if let Some(allow) = allow {
            extra.push((&b"Allow"[..], allow));
        }
        extra.push((&b"Cache-Control"[..], &b"no-store"[..]));
        self.respond_with(stream_id, status, reason, body, None, &extra)?;
        if let Some(request) = self.requests.get_mut(&stream_id) {
            request.complete = true;
            request.outcome = Outcome::Unmatched;
        }
        self.mark_finished(stream_id);
        self.charge(stream_id);
        self.emit_request(stream_id);
        self.release(stream_id);
        Ok(())
    }
}

/// The `Retry-After` a `503` carries, in seconds: §2.4's queue timeout rounded
/// up, never less than one second (§8: "`503` with `Retry-After`").
///
/// A client that is turned away because every worker is busy should be told
/// when to come back, and the queue timeout is the number the server can
/// actually promise: it is how long a request that *did* fit was willing to
/// wait. Zero — a queue that never waits — still says one second, because
/// `Retry-After: 0` asks a client to spin.
pub(super) fn retry_after_seconds(timeout: Duration) -> u64 {
    let seconds = timeout
        .as_secs()
        .saturating_add(u64::from(timeout.subsec_nanos() > 0));
    seconds.max(1)
}

/// The reason phrase and body of a status the scheduler writes itself.
///
/// `405` is the static responder's method gate (`rewrite::decide`, design §4.4)
/// and the only status here that is not also an app-path refusal: a `POST` to a
/// path the responder serves is answered `Method Not Allowed`, with the one
/// `Allow: GET, HEAD` the rejection helper adds.
pub(super) fn canned(status: u16) -> (&'static str, &'static str) {
    match status {
        400 => ("Bad Request", "bad request\n"),
        404 => ("Not Found", "not found\n"),
        405 => ("Method Not Allowed", "method not allowed\n"),
        413 => ("Content Too Large", "content too large\n"),
        502 => ("Bad Gateway", "bad gateway\n"),
        503 => ("Service Unavailable", "unavailable\n"),
        504 => ("Gateway Timeout", "gateway timeout\n"),
        _ => ("Error", "error\n"),
    }
}

/// Whether a static admission slot may be handed back now (design §4.6).
///
/// `holds_slot && !pumping`: a request that never took a slot has nothing to
/// give back, and one whose `pread` is still parked keeps it until the read
/// result arrives — a `pread` on a stalled mount cannot be cancelled, so
/// releasing it earlier would free the slot (and the descriptor) while the
/// blocking task still owns it.
///
/// It is the one predicate [`Scheduler::release_static_slot`] consults, and the
/// timeout and cancellation paths reach the slot through that function, so a
/// figure that disagrees with this one cannot free a parked request.
fn slot_releasable(holds_slot: bool, pumping: bool) -> bool {
    holds_slot && !pumping
}
