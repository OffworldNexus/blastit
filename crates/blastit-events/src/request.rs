//! The `request` record: the routing decision and outcome of one request, with
//! its query string dropped on the way in.

/// How a request ended, for `request` events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Outcome {
    /// The view answered: it produced a complete response, whatever its status
    /// — a `5xx` an application answers itself (a framework's `500`, a
    /// script's `http_response_code(500)`) is still an answer, and `status`
    /// carries the failure.
    Ok,
    /// No route matched, `404`.
    Unmatched,
    /// The admission queue was full, `503`.
    QueueFull,
    /// The queue wait exceeded `BLASTIT_QUEUE_TIMEOUT`, `503`. Requests only: a
    /// websocket is never given this outcome.
    QueueTimeout,
    /// `BLASTIT_REQUEST_TIMEOUT` expired first, `504`.
    Timeout,
    /// The view process died mid-request, `502`.
    ViewDied,
    /// The handler did not return, and the `5xx` it had answered is the response.
    ///
    /// Two shapes carry it: the handler bailed out of the request (`exit()`,
    /// `die()`, or a fatal the SAPI shim contained), and the handler threw and
    /// the runtime answered `500` (`DONE { Errored }`, #647). Whether the worker
    /// also retires after it makes no difference to the label.
    ///
    /// Distinct from [`Ok`](Self::Ok) because the handler never returned, so the
    /// request is a failed one; and from [`ViewDied`](Self::ViewDied) because
    /// the view answered before anything went wrong — not a death mid-request,
    /// and not a response cut off after its head (that one is `view_died`).
    Bailed,
    /// The client went away before the response was complete.
    ClientGone,
    /// The flow spent its debt cap (`BLASTIT_FQ_MAX_DEBT`) while another request
    /// waited: a websocket is closed `1013` (ADR-0018 point 8), and a plain request
    /// is answered `503` with `Retry-After: 1` before its head, or cut with
    /// `RESP_ABORT` after it.
    DebtCap,
    /// The socket sent more messages than `WS_INBOUND_MESSAGES` while its view
    /// could not take them, so it was closed `1013`.
    WsBacklog,
}

impl Outcome {
    /// The name used in the JSON stream.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Unmatched => "unmatched",
            Self::QueueFull => "queue_full",
            Self::QueueTimeout => "queue_timeout",
            Self::Timeout => "timeout",
            Self::ViewDied => "view_died",
            Self::Bailed => "bailed",
            Self::ClientGone => "client_gone",
            Self::DebtCap => "debt_cap",
            Self::WsBacklog => "websocket_backlog",
        }
    }
}

/// The routing decision and the outcome of one request (§8.1 `request`).
///
/// There is deliberately no field for the query string, headers, bodies or
/// anything else that carries personal data. The `path` is only ever set by
/// [`RequestInfo::from_target`], which drops the query string.
#[derive(Debug, Clone, PartialEq)]
pub struct RequestInfo {
    pub(crate) method: String,
    pub(crate) path: String,
    pub(crate) rule: Option<u32>,
    pub(crate) status: u16,
    pub(crate) outcome: Outcome,
    pub(crate) queued_ms: f64,
    pub(crate) duration_ms: f64,
    pub(crate) bytes_in: u64,
    pub(crate) bytes_out: u64,
    pub(crate) remote_addr: String,
    /// The CPU charged to the request's flow, in nanoseconds (D5).
    pub(crate) cost_ns: u64,
    /// The view's thread CPU time over the same span, when it reported one.
    pub(crate) cpu_ns: Option<u64>,
}

impl RequestInfo {
    /// A `request` record for `request_target`, with everything from the first
    /// `?` on (the query string) dropped.
    ///
    /// The remaining fields start at their zero values; set them with the
    /// `with_*` builders.
    pub fn from_target(method: impl Into<String>, request_target: &str) -> Self {
        Self {
            method: method.into(),
            path: strip_query(request_target).to_owned(),
            rule: None,
            status: 0,
            outcome: Outcome::Ok,
            queued_ms: 0.0,
            duration_ms: 0.0,
            bytes_in: 0,
            bytes_out: 0,
            remote_addr: String::new(),
            cost_ns: 0,
            cpu_ns: None,
        }
    }

    /// The request method, as received.
    pub fn method(&self) -> &str {
        &self.method
    }

    /// The routed `PATH_INFO`: the request target without its query string.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Index of the matching `path` regex in the route, `None` when unmatched.
    pub fn rule(&self) -> Option<u32> {
        self.rule
    }

    /// The status sent to the client.
    pub fn status(&self) -> u16 {
        self.status
    }

    /// How the request ended.
    pub fn outcome(&self) -> Outcome {
        self.outcome
    }

    /// Time spent queued for a worker slot, in milliseconds.
    pub fn queued_ms(&self) -> f64 {
        self.queued_ms
    }

    /// Time from admission to the last response byte, in milliseconds.
    pub fn duration_ms(&self) -> f64 {
        self.duration_ms
    }

    /// Bytes read from the client.
    pub fn bytes_in(&self) -> u64 {
        self.bytes_in
    }

    /// Bytes written to the client.
    pub fn bytes_out(&self) -> u64 {
        self.bytes_out
    }

    /// The client address, or the `X-Forwarded-For` value when trusted.
    pub fn remote_addr(&self) -> &str {
        &self.remote_addr
    }

    /// The CPU charged to the request's flow, in nanoseconds (D5).
    ///
    /// This is what the scheduler debited for the request: the CPU its `COST`
    /// frames debited as it went, plus what the end report added at the close,
    /// capped at the wall time the scheduler observed. Wall time is never
    /// charged. A handler that bailed out of its request (the worker retires
    /// after it) has its end report disbelieved, so it pays only the CPU its
    /// `COST` frames streamed. A `5xx` an app *answered* is charged like any
    /// other answer, a `5xx` a handler threw on (`DONE { Errored }`) is not a
    /// bailout for billing, and a `5xx` the scheduler wrote itself
    /// (`502`/`503`/`504`) is charged no CPU, since no view spent any on it.
    pub fn cost_ns(&self) -> u64 {
        self.cost_ns
    }

    /// The view's thread CPU time over the request, when it reported one.
    ///
    /// `None` means the end frame carried no `RESP_END_COST` — a view built
    /// before D5, a crash, a timeout, a cancellation — or that the view had no
    /// thread CPU clock to measure with, so nothing was measured on that side.
    pub fn cpu_ns(&self) -> Option<u64> {
        self.cpu_ns
    }

    /// Sets the index of the matching `path` regex.
    #[must_use]
    pub fn with_rule(mut self, rule: u32) -> Self {
        self.rule = Some(rule);
        self
    }

    /// Sets the status sent to the client.
    #[must_use]
    pub fn with_status(mut self, status: u16) -> Self {
        self.status = status;
        self
    }

    /// Sets how the request ended.
    #[must_use]
    pub fn with_outcome(mut self, outcome: Outcome) -> Self {
        self.outcome = outcome;
        self
    }

    /// Sets the queued and total times, in milliseconds.
    #[must_use]
    pub fn with_timings(mut self, queued_ms: f64, duration_ms: f64) -> Self {
        self.queued_ms = queued_ms;
        self.duration_ms = duration_ms;
        self
    }

    /// Sets the byte counters.
    #[must_use]
    pub fn with_bytes(mut self, bytes_in: u64, bytes_out: u64) -> Self {
        self.bytes_in = bytes_in;
        self.bytes_out = bytes_out;
        self
    }

    /// Sets what the request cost the view process (D5), in nanoseconds.
    ///
    /// `cost_ns` is what the scheduler debited: the CPU the view's `COST` frames
    /// streamed, plus what its end report added, capped at the wall time the
    /// scheduler observed. `cpu_ns` is the worker's thread CPU time over the
    /// same span, or `None` when it had no measurement to report.
    #[must_use]
    pub fn with_cost(mut self, cost_ns: u64, cpu_ns: Option<u64>) -> Self {
        self.cost_ns = cost_ns;
        self.cpu_ns = cpu_ns;
        self
    }

    /// Sets the client address.
    #[must_use]
    pub fn with_remote_addr(mut self, remote_addr: impl Into<String>) -> Self {
        self.remote_addr = remote_addr.into();
        self
    }
}

/// The request target without its query string.
///
/// §8.1 never logs query strings, so this is how a request target becomes the
/// `path` of a `request` event. A `#` is kept: it can be part of a path, and
/// fragments are not sent in a request line.
pub fn strip_query(request_target: &str) -> &str {
    match request_target.split_once('?') {
        Some((path, _)) => path,
        None => request_target,
    }
}
