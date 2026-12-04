//! What a request is charged, and the `request` and `process.retired` events (D5, R19, §8.1).

use super::*;

impl Scheduler {
    /// What this request cost, and what the flow is charged for it (D5, `R19`).
    ///
    /// For a request a view answered, the cost is the view's own report when
    /// there is one, **clamped** into `[floor, observed]`, where `observed` is
    /// the time the scheduler saw between dispatch and completion and `floor`
    /// the time up to the view's first response frame. Both bounds are the
    /// scheduler's own measurements, and both are needed because a view process
    /// is sandboxed and may be compromised: a report that claims more time than
    /// the request could possibly have taken would let one client buy the whole
    /// queue, and a report of nothing would let it keep its place at the front
    /// for free — while the floor is exactly the time the view cannot hide,
    /// because shortening it means delaying its own client's response.
    ///
    /// With no report — the view crashed, timed out, was cancelled, the client
    /// went away, or the view was built before D5 — the observed time is charged
    /// instead.
    ///
    /// A request a view **bailed out of** (`view_answered`, `bailed` and
    /// `status >= 500`: a `5xx` a contained `exit()`/`die()`/fatal answered —
    /// `zend_bailout()` swallowed by the SAPI shim, reported by `DONE`) is
    /// charged `R19`'s crash/`504` ceiling instead, and its report is not
    /// believed at all. A failing view is exactly the one whose report must not
    /// be believed: a script that dies 18 ms into a request but says it worked
    /// for 3 ms would let a client crash-loop for a fifth of its cost.
    /// `ceiling = observed_wall_ns * max_threads`, and the live thread count of
    /// the single-threaded PHP worker `ADR-0010` forks is one; no kernel floor
    /// can exceed one process's own wall time, so `ceiling.max(kernel_floor_ns)`
    /// is that wall. The span charged is the one the `request` event reports as
    /// `duration_ms` — arrival to the last byte — so a bailed request is always
    /// charged at least the wall time its client waited.
    ///
    /// The requirement is both a view's own `RESP_HEAD` **and** a `DONE` that
    /// says `bailed` ([`answered_a_bailout`]): a `5xx` an app answered itself
    /// returned from its handler, so it keeps the clamp like any other answer,
    /// and a `5xx` the scheduler wrote itself (the `502` of a view that never
    /// answered, a `504` timeout, a `503` refusal) keeps the
    /// dispatch→completion rule — the view never reported anything for it, so
    /// there is nothing of its to distrust, and the crash bill's
    /// arrival→last-byte span would charge a queue wait the request never spent
    /// on a worker.
    ///
    /// It is idempotent, and every path that concludes a request charges before
    /// it emits that request's `request` event: the response end,
    /// the scheduler's own answer, a cancellation, a refusal, a view failure.
    /// [`Scheduler::release`] charges as the fallback for the requests no
    /// earlier path could charge. Two of them are the deferred `5xx` a view
    /// answered: the one whose `DONE` labels it, and the one whose
    /// view's channel closes before that `DONE` ever arrives
    /// ([`Scheduler::view_gone`] cannot charge it either, because it is already
    /// complete). The third is a `DONE` that answers a response whose head is
    /// out but whose `RESP_END` never came ([`Scheduler::view_done`]'s
    /// `head_sent && !complete` arm). Every other request is charged by the
    /// path that concluded it, and the second call is a no-op.
    ///
    /// The fair-queue debit therefore lands at the first of those charges, not
    /// at the release that frees the slot: when the request already has a view,
    /// a client cancellation and a refused body both leave the slot held to
    /// that view's `DONE`, so the flow is debited when the response ends and
    /// its release comes later; a view-less request releases in the
    /// same turn, so its debit and its release coincide. That endpoint is
    /// deliberate: the span billed is the request's own, and splitting the
    /// debit from the charge would need a residual carried to release while the
    /// event must already report the charge.
    pub(super) fn charge(&mut self, stream_id: u32) {
        let Some(request) = self.requests.get(&stream_id) else {
            return;
        };
        if request.charged {
            return;
        }
        let now = Instant::now();
        let observed = request
            .dispatched_at
            .map(|since| now.duration_since(since))
            .map(nanos)
            .unwrap_or(0);
        let floor = match (request.dispatched_at, request.head_at) {
            // Dispatch to the view's first frame: the view's own work on the
            // request, which it cannot hide without delaying its client.
            (Some(dispatched), Some(head)) => head.duration_since(dispatched),
            _ => Duration::ZERO,
        };
        let floor = nanos(floor)
            // A clock that cannot go backwards still cannot make the floor the
            // ceiling: `clamp` would panic on `floor > observed`.
            .min(observed);
        // The event's own `duration_ms` span (`arrival` to the last byte), which
        // is what `R19`'s ceiling is taken from when a view failed the request;
        // `finished_at` is set before every charge, and `now` is the same
        // instant the event would fall back to.
        let finished = request.finished_at.unwrap_or(now);
        let charged = charge_ns(Charge {
            reported: request.report.map(|report| report.wall_ns),
            floor,
            observed,
            wall: nanos(finished.saturating_duration_since(request.arrived)),
            failed: answered_a_bailout(request.view_answered, request.status, request.bailed),
        });
        let flow = request.flow;
        if let Some(request) = self.requests.get_mut(&stream_id) {
            request.charged_ns = charged;
            request.charged = true;
        }
        if let Some(flow) = flow {
            self.queue.debit(&flow, charged, Instant::now());
        }
    }

    /// Emits the one `request` event a request gets, once (§8.1).
    ///
    /// [`Scheduler::charge`] runs first, always: the event reports
    /// `charged_ns`, so an event emitted before its charge says `cost_ns: 0`
    /// for a request that did hold a worker . The debug assertion is
    /// what keeps that ordering true for every path.
    pub(super) fn emit_request(&mut self, stream_id: u32) {
        let Some(request) = self.requests.get(&stream_id) else {
            return;
        };
        if request.emitted {
            return;
        }
        debug_assert!(
            request.charged,
            "a request event is emitted only after the request was charged"
        );
        let now = Instant::now();
        let queued_until = request.dispatched_at.unwrap_or(now);
        let queued_ms = millis(queued_until.duration_since(request.arrived));
        // §8.1: `duration_ms` is the time to the last response byte, which is
        // where `finished_at` was set. The event itself may wait for the view's
        // `DONE` (D5), which is where the cost report travels.
        let duration_ms = millis(
            request
                .finished_at
                .unwrap_or(now)
                .duration_since(request.arrived),
        );
        // §8.1: the `path` is the routed `PATH_INFO`, and never a query
        // string. A target the scheduler could not decode has no `PATH_INFO`
        // at all, so it reports the target with its query string removed.
        //
        // Both are handed to `from_target` as borrowed text, which is what
        // strips the query and allocates the `path` once: cloning `path_info`
        // first would allocate the same string twice per request.
        let method = String::from_utf8_lossy(&request.head.method);
        let routed_path = match &request.path_info {
            Some(path_info) => Cow::Borrowed(path_info.as_str()),
            None => String::from_utf8_lossy(path_of_target(&request.head.target)),
        };
        let mut info = RequestInfo::from_target(&*method, &routed_path)
            .with_status(request.status)
            .with_outcome(request.outcome)
            .with_timings(queued_ms, duration_ms)
            .with_bytes(request.bytes_in, request.bytes_out)
            .with_remote_addr(request.head.remote_addr.clone())
            .with_cost(
                request.charged_ns,
                // The view's own CPU measurement, when it could take one:
                // absent is not the same as zero (§8.1).
                request.report.and_then(|report| report.cpu_ns),
            );
        if let Some(rule) = request.rule {
            info = info.with_rule(rule);
        }
        let mut event = Event::now(Component::Scheduler, EventKind::Request(info))
            .with_request_id(request.request_id.clone());
        if let Some(route) = request.route
            && !request.learn_fallback
            && let Some(route) = self.routes.get(route)
        {
            event = event.with_route(route.name.clone());
        } else if !request.learn_fallback && served_by_static(request) {
            // §9.2: the `static` mount answered, and saying so is the whole
            // point of the column: a served file otherwise reads
            // `GET /css/app.css` with an unmatched route, as if nothing had
            // matched it. A request neither a mount nor a route claimed keeps
            // `None` and still renders `(unmatched)`.
            event = event.with_route("static".to_string());
        }
        if let Some(request) = self.requests.get_mut(&stream_id) {
            request.emitted = true;
        }
        (self.emit)(event);
    }

    /// Emits `process.retired` for a view the scheduler retired (§8.1).
    pub(super) fn emit_retired(&mut self, key: ViewKey, reason: &RetireReason) {
        let uid = self
            .routes
            .get(key.route)
            .map(|route| route.uid)
            .unwrap_or(0);
        let mut event = Event::now(
            Component::Scheduler,
            EventKind::ProcessRetired(ProcessRetired::new(key.pid, uid, reason.clone())),
        );
        if let Some(route) = self.routes.get(key.route) {
            event = event.with_route(route.name.clone());
        }
        (self.emit)(event);
    }
}

/// Milliseconds as a float, for `request` events.
pub(super) fn millis(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

/// The outcome of a response a view completed: `ok`, or — when the handler
/// bailed out of a `5xx` it had already answered — [`Outcome::Bailed`].
///
/// The status alone decides nothing. An app that answers
/// `http_response_code(500)`, Django's own `500`, a Node or JVM error response:
/// the view **returned** from the handler and produced a complete response, so
/// it is [`Outcome::Ok`] — the crate's gloss for exactly that, "the view
/// answered" — and `status` carries the failure. Only `bailed` (the `DONE` the
/// SAPI shim sends for a contained `exit()`/`die()`/fatal) is a request whose
/// handler never returned, and it is not `view_died` either: it answered before
/// it went away, so it is no death mid-request ([`Outcome::Bailed`]'s own
/// gloss). The worker retires after that request — a bailout leaves the
/// interpreter unusable (`crates/blastit-view-php/src/worker.rs`) — and its ordered
/// `view.chan` frames are read before the close that would fail what it owes
/// ([`Scheduler::view_exited`]).
///
/// `view_answered` is required because a bailout with no `RESP_HEAD` from the
/// view answered nothing at all, so there is no completed response to label. It
/// has to be the view's own head: a `5xx` the scheduler wrote itself
/// is an answer the view never gave.
pub(super) fn completed_outcome(view_answered: bool, status: u16, bailed: bool) -> Outcome {
    if view_answered && status >= 500 && bailed {
        Outcome::Bailed
    } else {
        Outcome::Ok
    }
}

/// Whether a view **bailed out of a `5xx` it had answered**, which is what
/// `R19` charges the crash ceiling for.
///
/// All three halves are needed, and each keeps a different request out of the
/// crash bill:
///
/// * `bailed` is the `DONE`'s own word — the handler did not return. An app's
///   own `500` returned, so its report is believed within the clamp exactly
///   like a `200`'s.
/// * `view_answered` is set only when a `RESP_HEAD` came from the view, so a
///   `5xx` the scheduler wrote itself — the `502` of a view that never
///   answered, the `504` of `BLASTIT_REQUEST_TIMEOUT`, a `503` refusal — is not
///   a view failure and keeps the dispatch→completion charge: the view never
///   reported for it, and the crash bill's arrival→last-byte span would charge
///   a queue wait the request never spent on a worker.
///   `head_sent` cannot say this: `respond` sets that one too, for a head the
///   scheduler wrote, and a view that bails out *after* the scheduler already
///   answered that same request must not turn it into the crash bill.
/// * `status >= 500` keeps a bailout that still completed its response
///   (`echo "…"; exit;` answers `200`) out of the crash rule: the client got
///   everything the app produced.
pub(super) const fn answered_a_bailout(view_answered: bool, status: u16, bailed: bool) -> bool {
    view_answered && bailed && status >= 500
}

/// Whether a `DONE` may label a response the scheduler already completed.
///
/// Only a response the **view** answered can carry the handler's own verdict: a
/// `5xx` the scheduler wrote itself — a `504` timeout, the `502` of a view that
/// died — is that answer, and a view that finishes afterwards, even with
/// `DONE { Bailed }`, must not turn it into `bailed` nor into `R19`'s crash
/// bill. A cancelled request keeps the label it already has for the same reason.
pub(super) const fn a_done_may_relabel_a_completed_5xx(
    view_answered: bool,
    cancelled: bool,
    status: u16,
) -> bool {
    !cancelled && view_answered && status >= 500
}

/// The facts one request's charge is decided from (D5, `R19`).
pub(super) struct Charge {
    /// What the view reported (`RESP_END_COST`'s wall time), when it sent one.
    pub(super) reported: Option<u64>,
    /// Dispatch to the view's first response frame.
    pub(super) floor: u64,
    /// Dispatch to completion: the scheduler's own upper bound.
    pub(super) observed: u64,
    /// Arrival to the last byte: the event's `duration_ms`, in nanoseconds.
    pub(super) wall: u64,
    /// A view answered this request by **bailing out of a `5xx`**
    /// ([`answered_a_bailout`]).
    pub(super) failed: bool,
}

/// What one request is charged, in nanoseconds.
///
/// A request a view **bailed out of** is charged its **wall** time — `R19`'s
/// `ceiling.max(kernel_floor_ns)`, which is that wall at the one live thread
/// such a worker has, and which no kernel floor can exceed for one process —
/// and its report is not believed at all. A failing view is exactly the one
/// whose report must not be believed: a script that dies 18 ms into a request
/// but says it worked for 3 ms would let a client crash-loop for a fifth of its
/// cost. Everything else keeps the documented clamp: the report between the
/// view's first frame and the scheduler's own observation, or the observation
/// when there was no report — including an app's own `500`, whose handler
/// returned and whose report is therefore as good as a `200`'s, and a `502` or
/// `504` the scheduler wrote itself: the view never reported for it, and the
/// crash bill's arrival→last-byte span would charge a queue wait the request
/// never spent on a worker. The two are decided by [`answered_a_bailout`], never
/// by the status alone.
pub(super) fn charge_ns(charge: Charge) -> u64 {
    if charge.failed {
        return charge.wall;
    }
    match charge.reported {
        Some(reported) => reported.clamp(charge.floor, charge.observed),
        None => charge.observed,
    }
}

/// Whether a `static` mount answered this request (§9.2).
///
/// The mount is recorded on every request the responder admitted, so this is
/// exactly "a mount served this" — a genuinely unmatched path has no mount and
/// keeps its `(unmatched)` rendering. A request a mount matched but a **view**
/// then answered keeps its route name, because the route branch is asked first.
fn served_by_static(request: &Request) -> bool {
    #[cfg(feature = "static")]
    {
        request.static_mount.is_some()
    }
    #[cfg(not(feature = "static"))]
    {
        // A build without the responder has no mount a request could hold.
        let _ = request;
        false
    }
}
