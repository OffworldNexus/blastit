//! What a request is charged, and the `request` and `process.retired` events (D5, R19, §8.1).

use super::cost::{Closing, closing_cpu_ns, in_flight_ns, kernel_closing_ns};
use super::*;

impl Scheduler {
    /// What this request's CPU costs its flow, and when (ADR-0018, D5, `R19`).
    ///
    /// A request is charged **CPU only**: a thread that waits on I/O spends none,
    /// so a slow request is not a debit. The view streams what it spends as
    /// `COST` frames, one before each send, and [`Scheduler::view_cost`] debits
    /// each as it arrives. `charge` runs at the request's close and debits only
    /// the rest: the end report's CPU, capped by the wall time the scheduler
    /// observed between dispatch and completion, less what the `COST` frames
    /// already debited ([`closing_cpu_ns`]).
    ///
    /// A request with no report (the view crashed, timed out, was cancelled, or
    /// the client went away), and a view with no thread clock, closes with no
    /// report-based CPU. So does a request a view **bailed out of**
    /// (`view_answered`, `bailed` and `status >= 500`: a `5xx` a contained
    /// `exit()`/`die()`/fatal answered, reported by `DONE`): its report is not
    /// believed at all, and a crash must not be able to shorten its own bill.
    ///
    /// The close pays what its own report adds, and nothing for the rest of the
    /// view's **kernel total** (ADR-0018 point 7): the process's CPU, read from
    /// `/proc` now, that its flows have not paid stays in the view's unowned
    /// budget ([`cost::kernel_closing_ns`]). A request that streams nothing and
    /// never reports therefore pays nothing, and its process's start-up CPU is
    /// not billed to it. Two closes pay that remainder instead, because the
    /// unowned budget cannot hold it: a bailed-out request, whose view is retired
    /// right after, and a close whose total cannot be read, which fails closed to
    /// the wall time the request was in flight (`R19`'s ceiling).
    ///
    /// It is idempotent, and every path that concludes a request charges before
    /// it emits that request's `request` event: the response end, the scheduler's
    /// own answer, a cancellation, a refusal, a view failure.
    /// [`Scheduler::release`] charges as the fallback for the requests no earlier
    /// path could charge: the deferred `5xx` a view answered (its `DONE` labels it,
    /// or its channel closes first), and a `DONE` for a response whose head is out
    /// but whose `RESP_END` never came. The event's `cost_ns` is the whole charge:
    /// the streamed CPU plus the close.
    ///
    /// The fair-queue debit for the close lands at the first of those charges,
    /// not at the release that frees the slot: when the request already has a
    /// view, a client cancellation and a refused body both leave the slot held
    /// to that view's `DONE`, so the close is debited when the response ends. That
    /// endpoint is deliberate: the event must already report the charge.
    pub(super) fn charge(&mut self, stream_id: u32) {
        let Some(request) = self.requests.get(&stream_id) else {
            return;
        };
        if request.charged {
            return;
        }
        let now = Instant::now();
        let facts = Closing {
            reported: request.report.and_then(|report| report.cpu_ns),
            observed: in_flight_ns(request, now),
            streamed: request.streamed_cpu_ns,
            failed: answered_a_bailout(request.view_answered, request.status, request.bailed),
        };
        let streamed = request.streamed_cpu_ns;
        let flow = request.flow;
        let view = request.view.map(|(key, _)| key);
        let closing = match view {
            Some(key) => {
                // The kernel total, read now: a process that is gone, or that the pid
                // no longer names, yields `None`, and the close fails closed.
                let kernel = self.kernel_total(key);
                let cpu = self.view_cpu.entry(key).or_default();
                let closing = kernel_closing_ns(&facts, cpu.paid, kernel);
                cpu.paid = cpu.paid.saturating_add(closing);
                closing
            }
            None => closing_cpu_ns(&facts),
        };
        let charged = streamed.saturating_add(closing);
        if let Some(request) = self.requests.get_mut(&stream_id) {
            request.charged_ns = charged;
            request.charged = true;
        }
        if let Some(flow) = flow {
            self.queue.debit(&flow, closing, now);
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

/// The outcome of a response a view completed: `ok`, or — when the handler did
/// not return and the `5xx` it had answered is the response — [`Outcome::Bailed`].
///
/// The status alone decides nothing. An app that answers
/// `http_response_code(500)`, Django's own `500`, a Node or JVM error response:
/// the view **returned** from the handler and produced a complete response, so
/// it is [`Outcome::Ok`] — the crate's gloss for exactly that, "the view
/// answered" — and `status` carries the failure. `done` is what says whether the
/// handler returned. A `DONE { Bailed }` (the `DONE` the SAPI shim sends for a
/// contained `exit()`/`die()`/fatal) and a `DONE { Errored }` (a handler that
/// threw, answered `500`, and whose worker was not retired) both mean it did
/// not, and both label a `5xx` the view answered `bailed` (#647). Neither is
/// `view_died`: the view answered before anything went wrong, so it is no death
/// mid-request ([`Outcome::Bailed`]'s own gloss). Only `Bailed` retires the
/// worker — a bailout leaves the interpreter unusable
/// (`crates/blastit-view-php/src/worker/runtime.rs`) — and its ordered
/// `view.chan` frames are read before the close that would fail what it owes
/// ([`Scheduler::view_exited`]).
///
/// `view_answered` is required because a bailout with no `RESP_HEAD` from the
/// view answered nothing at all, so there is no completed response to label. It
/// has to be the view's own head: a `5xx` the scheduler wrote itself
/// is an answer the view never gave.
pub(super) fn completed_outcome(view_answered: bool, status: u16, done: DoneOutcome) -> Outcome {
    let handler_did_not_return = matches!(done, DoneOutcome::Bailed | DoneOutcome::Errored);
    if view_answered && status >= 500 && handler_did_not_return {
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
