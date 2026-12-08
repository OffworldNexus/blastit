//! The scheduler itself: one task, one state machine (ARCHITECTURE.md §2.4).
//!
//! [`run`] wires up `http.chan`, `ctl.chan` and one reader/writer pair per
//! `view.chan`, then loops over the four things that can happen: a frame from
//! http, a frame from a view, a message from init, or a timer. Everything that
//! decides what happens next — routing, admission, dispatch, timeouts,
//! retirement — lives in [`Scheduler`] and runs on that one task, so there are
//! no locks anywhere.
//!
//! # The loop never waits for a peer
//!
//! A shared channel carries many streams, so nothing on the scheduler's task
//! may wait for one slow stream, one slow client or one slow view to catch up
//! (§3.1, "Flow control"). Two rules follow, and both hold here:
//!
//! * **Every peer has its own writer task**, fed by a queue that
//!   [`crate::task::Outbound::push`] fills without awaiting. The byte
//!   accounting keeps that queue bounded: a view whose queue passes
//!   `4 × INITIAL_WINDOW` plus slack is *recycled* instead of buffered, and
//!   `http.chan` passing 64 MiB is fatal for the scheduler.
//! * **Every reader always keeps reading.** Bodies are bounded by per-stream
//!   credit instead of by stopping a channel: each body starts with
//!   `INITIAL_WINDOW` bytes of credit, `WINDOW` frames extend it, and a peer
//!   that sends beyond its credit has broken the protocol.
//!
//! The [`Emit`] callback is the one thing that runs inline: it must not block.
//!
//! # Where the decisions differ from §2.4, and why
//!
//! * The `request` event's `path` is the routed `PATH_INFO`: percent-decoded,
//!   `SCRIPT_NAME` stripped, and never a query string (§8.1). A request the
//!   scheduler answers before routing (a `400`) has no `PATH_INFO`, so it
//!   reports the target with its query string removed instead.
//! * `request_timeout` is measured from dispatch, not from arrival: a request
//!   that waited in the queue then gets its full time on a worker thread, and
//!   the wait itself is reported separately in `queued_ms`.
//! * Percent-decoding, control-byte and `SCRIPT_NAME` failures reuse the
//!   `unmatched` outcome: no view was involved, and §8.1's outcome list is
//!   closed.
//! * The health path is matched against the decoded path *before*
//!   `BLASTIT_SCRIPT_NAME` is stripped, so it is the absolute path the
//!   operator configured, and only `GET` and `HEAD` reach it.
//! * A view that exceeds its response credit, or one whose outbound queue
//!   overflows, is retired with `credit_overflow`, a
//!   [`RetireReason::Other`] (§8.1's reasons are init's: idle, max_requests,
//!   stuck_threads, memory_pressure, lru_cap, reload).
//! * A `RESP_ABORT` from a view is reported with the `view_died` outcome, and
//!   so is a `DONE { Errored }` that arrives before its response is complete:
//!   §8.1's outcome list is closed and has no "the app failed", so a response
//!   that died under the view is labelled like a process that did. A `5xx` a
//!   view **completed** is neither: it is `ok` when the handler returned, and
//!   `bailed` when the handler did not — a contained `exit()`/`die()`/fatal
//!   that answered it and retires that worker (`DONE { Bailed }`), or a handler
//!   that threw and was answered `500` (`DONE { Errored }`, #647), which keeps
//!   its worker and is billed no crash.
//! * A `DRAIN` rejects new requests with `503`/`queue_full` (the closest of the
//!   seven outcomes, which §8.1 closes), and answers every request it can no
//!   longer serve the same way: a queued one with no worker left to take it,
//!   and one still collecting its body ([`Scheduler::reject_unserved`]). A
//!   reload's drain (`RELOAD_DRAIN`) instead admits and queues, and hands each
//!   request it never dispatched back to http (`RETRY`) for the replacement
//!   scheduler: see [`Scheduler::hand_back`].
//! * A scheduler-written body is sent even for a `HEAD` request: deciding not
//!   to is http's business, not the scheduler's (§2.3).
//! * §8 Sizing's derived `BLASTIT_MAX_VIEW_PROCESSES` default is taken twice:
//!   provisionally at startup, so the eager or preforked burst obeys it, and
//!   again at the first `SPAWNED`, which is the first moment §8's "usage after
//!   preload" exists (init forks every view from its supervision loop, which
//!   begins only once the app is preloaded, §4). From then on it is re-derived
//!   from the cost per view that is *measured* as views come up (see
//!   [`Scheduler::measure_view_memory`]) and reported as `process.cap` when it
//!   changes.
//! * The LRU cap only ever retires a view that is `READY`, has nothing in
//!   flight and has no request waiting in the queue for its own route
//!   ([`Scheduler::evictable_view`]). Anything else and a request would fail
//!   only because the cap was busy killing the very process that would have
//!   served it — a real instance did that thousands of times a second, and
//!   answered every request `503`. With no evictable view the request keeps
//!   waiting for a worker slot, bounded by `BLASTIT_QUEUE_TIMEOUT` as usual.
//! * A worker that answers `DONE { Bailed }` retires by design — its handler
//!   never returned, so the runtime retires the process after that request
//!   ([`View::retiring`]). Nothing new is dispatched to it: the pump between
//!   that frame and the ordered close grows a replacement for the queue, so a
//!   request queued behind a `DONE { Bailed }` retirement is served, never
//!   answered `502`/`view_died`. The promise is only that wide: the
//!   runtime also retires after answering a `DONE { Errored }` and after an
//!   `Aborted` a client disconnect forced, and neither is marked — the
//!   scheduler cannot tell them from a request it had already answered itself
//!   ([`Scheduler::view_done`]). Those two shapes are covered only by the
//!   bounded [`Scheduler::expire_exited_views`] path, one `request_timeout`
//!   after the retirement, not at the next dispatch.
//! * Spawning is also refused while aggregate usage is above
//!   `BLASTIT_MEM_HIGH_WATERMARK` unless an evictable view can be retired
//!   first, so memory pressure never becomes retire-then-respawn thrash. A view
//!   retired for memory pressure cools its route's growth down for
//!   [`SchedulerConfig::spawn_backoff`]; no other retirement reason does, so a
//!   reload or a `max_requests` recycle never freezes a route that has requests
//!   waiting.
//! * A queued request for a route whose first view is still starting waits up to
//!   the larger of `BLASTIT_QUEUE_TIMEOUT` and `BLASTIT_REQUEST_TIMEOUT`: the wait
//!   is the app's own start-up, not a wait for a worker
//!   ([`Scheduler::queue_limit`]). `blastit dev` sets
//!   [`FirstViewBound::Unbounded`], so that wait has no end: a compile is waited
//!   for, and the request is answered when the view is `READY`. The queue's
//!   clock restarts whenever a route goes from no ready view to a ready one, so
//!   the requests that waited out the start are served by the view's capacity.
//! * Two settings exist that §8.2 does not name, because §2.4 asks for the
//!   behaviour without giving it a variable: [`SchedulerConfig::spawn_backoff`]
//!   ("don't spin") and the per-peer byte caps in this module.
//!
//! # Fair queuing (D5)
//!
//! With `BLASTIT_FAIR_QUEUING=on` the admission queue is ordered by
//! [`crate::fair`] instead of by arrival: surplus round-robin over two levels of
//! flow, within a route and across routes. Off — the
//! default — is exactly the FIFO §2.4 describes, including its one subtlety:
//! a request at the head that cannot be served must not hold up a later one
//! whose route has a ready view, so the walk skips it.
//!
//! The queue holds stream ids either way, and every path that removes a
//! request (dispatch, timeout, cancel, release) goes through the same
//! [`Admission::remove`], so the two orderings cannot drift apart.
//!
//! The CPU a fair flow is charged comes from the view process — the only place
//! that can measure it — and it is debited while the request runs, not only at
//! its end: each `COST` frame carries the thread CPU spent since the view's
//! previous send, and the scheduler debits it when it arrives (see the `cost`
//! module, ADR-0018). The end report (`RESP_END_COST`) closes the request with
//! the rest: its total CPU, capped by the wall time the scheduler itself
//! observed between dispatch and completion, less what `COST` already debited.
//! The debit is CPU the view reports, and a close pays no more than that report
//! (ADR-0018 point 7): the view's kernel total is read at every close, but what it
//! exceeds the flows' payments by is the view's own unowned budget. A thread that
//! waits on I/O spends no CPU, so it costs nothing. Wall time is a debit only when
//! the kernel total cannot be trusted. Both
//! numbers are untrusted, because a view is sandboxed and may be compromised, so
//! a report cannot claim more time than the request took, and a request whose
//! end frame carries no report (a timeout, a cancellation, a view that died)
//! closes with what its `COST` frames streamed, unless its view's process is gone
//! (the kernel total is unreadable): then it is charged the wall time its request
//! was in flight (`R19`). A request a view **bailed out of** — the handler
//! answered a `5xx` and then `exit()`ed, `die()`d or hit a fatal the SAPI shim
//! contained, so it never returned — its report is not
//! believed, and it pays the kernel total its flows have not paid (its view is
//! retired right after), so a crash loop pays for
//! the CPU its process spent, never its wall time. That fact is not on
//! `RESP_HEAD`; it is `DONE`'s `bailed`,
//! so a `5xx` a view answered is labelled and charged at its
//! `DONE`, one frame later. A `5xx` an app **answered itself** (a framework's
//! `500`, a script's `http_response_code(500)`) returned from its handler, so it
//! is `ok` with that status and keeps the clamp; a `5xx` the scheduler wrote
//! itself (`502`/`504`/`503`) keeps the dispatch→completion charge, because no
//! view answered it. `view_died` is the event table's "the view process died
//! mid-request", and the list is closed, so it is also the label for a response
//! that died under a live view (a `RESP_ABORT`, or a `DONE { Errored }` before
//! the response is complete) and for a stream failed on both sides; a `5xx` a
//! view completed is never it: it is `bailed` when the handler did not return.
//! The event
//! keeps both numbers as `cost_ns` (what was charged) and `cpu_ns` (what the
//! worker reported, `null` when it had no thread clock to read), and it is
//! still emitted when the scheduler learns the request ended — at `RESP_END`
//! for a response, otherwise at the statement that concludes it (the
//! scheduler's own answer, a cancellation, or release).
//!
//! Under contention a flow whose surplus sits at `-BLASTIT_FQ_MAX_DEBT` is cut
//! (ADR-0018 point 7(3)). A stream that has begun gets `RESP_ABORT`, a pending
//! head gets `503` with `Retry-After: 1`, and a websocket is closed `1013`. The
//! flow is cut only while a request of another flow waits (see `debt_cap` and
//! `websocket::expire`). No knob sets this: it follows from the debt floor.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
#[cfg(feature = "static")]
use std::io;
use std::os::fd::OwnedFd;
#[cfg(feature = "static")]
use std::os::unix::fs::FileExt;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::time::Duration;

use blastit_events::{
    Component, Event, EventKind, ManifestWarning, Outcome, ProcessCap, ProcessRetired,
    ProcessUnowned, RequestInfo, RetireReason, UnownedAction, WebSocketOpen,
};
use blastit_frame::{
    Ctl, DoneOutcome, Frame, FrameError, INITIAL_WINDOW, Limits, RawFrame, ReqHead, ReqHeadView,
    RequestCost, RespHead, TypeCode,
};
use blastit_ingress::{BodyPlan, apply_transcoded_headers, plan_body, transcode_buffered};
#[cfg(feature = "static")]
use blastit_manifest::MountTable;
use blastit_manifest::RoutingTable;
use tokio::net::UnixStream;
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::config::{FAIR_GC_INTERVAL, FirstViewBound, SchedulerConfig, derived_view_cap, nanos};
use crate::ctl::CtlChannel;
use crate::error::SchedulerError;
use crate::fair::{Cost, FairQueue, FlowRef};
use crate::path::{
    is_control_byte, normalize_script_name, path_of_target, percent_decode, strip_script_name,
};
#[cfg(feature = "static")]
use crate::rewrite::{Rewrite, decide, declares_body};
use crate::route::RouteInfo;
#[cfg(feature = "static")]
use crate::static_asset::{
    STATIC_CHUNK_BYTES, StaticFile, StaticOutcome, StaticRoot, is_dotfile, is_php_source, segments,
};
#[cfg(feature = "static")]
use crate::static_response::{StaticBody, StaticResponse};
use crate::task::{
    OutFrame, Outbound, PushError, WriterEnd, ctl_frame_size, flush_pending, read_frames, release,
    write_peer,
};

/// How many frames may be queued towards one view before its reader waits.
const VIEW_IN_CAPACITY: usize = 256;
/// How many `ctl.chan` messages may pile up before its task waits.
const CTL_IN_CAPACITY: usize = 64;
/// Bytes that may be queued towards http before the scheduler stops: nothing
/// on this path may buffer more than a handful of response windows.
const HTTP_OUTBOUND_CAP: usize = 64 * 1024 * 1024;
/// Bytes that may be queued towards one view: four windows plus room for a
/// head and a few small frames. Past it the view is recycled, not buffered.
const VIEW_OUTBOUND_CAP: usize = 4 * INITIAL_WINDOW as usize + 64 * 1024;
/// Bytes that may be queued towards init. `ctl.chan` traffic is tiny; a queue
/// this deep means init stopped reading, which is fatal anyway.
const CTL_OUTBOUND_CAP: usize = 1024 * 1024;
/// The `reason` a view is retired with when it breaks flow control, or when
/// its outbound queue overflows (§8.1's reasons are init's).
const CREDIT_OVERFLOW: &str = "credit_overflow";
/// How many finished static reads may wait for the scheduler before a blocking
/// task waits. At most one read per admission slot can ever be outstanding, so
/// this is a handful of windows rather than a queue.
#[cfg(feature = "static")]
const STATIC_IN_CAPACITY: usize = 64;
/// The `reason` a static response is aborted with when its file cannot be read
/// in full (design §4.6): a short read is never answered with a body shorter
/// than the `Content-Length` the head promised.
#[cfg(feature = "static")]
const STATIC_READ_FAILED: &str = "static: read failed";

/// One finished static read, on its way back to the scheduler.
///
/// The [`StaticBody`] travels with the bytes so the descriptor the resolver
/// opened is never duplicated: a blocked read keeps it, and the scheduler's next
/// read takes it back from here.
#[cfg(feature = "static")]
struct StaticRead {
    /// The `http.chan` stream this read belongs to.
    stream_id: u32,
    /// The body source, with its `offset` still at the byte this read started
    /// from; the scheduler advances it when it accepts the bytes.
    body: StaticBody,
    /// How many bytes were asked for. Anything else — an error, or a read that
    /// returned fewer bytes than this — aborts the response.
    want: usize,
    /// The bytes read, or why the read failed.
    result: io::Result<Vec<u8>>,
}

/// The message a finished static read travels back on.
#[cfg(feature = "static")]
type StaticReadMsg = StaticRead;
/// A build without the `static` responder opens no read task and no root, so
/// its channel carries the unit message and its arm never completes: the
/// sender is held for the whole run, and [`run`]'s loop is the same in both
/// builds.
#[cfg(not(feature = "static"))]
type StaticReadMsg = ();

/// Where a `request` or `process.retired` event goes.
///
/// init owns stdout (§8.1): the scheduler hands every event to this closure,
/// which writes it to the events pipe. **It must not block**: it is called
/// inline from the scheduler's loop, and a blocking callback would stop every
/// stream on every channel.
pub type Emit = Arc<dyn Fn(Event) + Send + Sync>;

/// A frame from `http.chan`, or the end of that channel.
enum HttpIn {
    /// One frame, muxed by the stream id http allocated, with its payload left
    /// as it was received (see [`Scheduler::on_http`]).
    Frame { id: u32, raw: RawFrame },
    /// http closed its end of the channel.
    Closed,
    /// http sent bytes that are not a frame. This is blastit's own code on the
    /// other end (§3.1), so it is fatal rather than a view's problem.
    Failed(FrameError),
}

/// Which view process a message came from: the route index plus the pid init
/// gave it.
///
/// The pid is what tells a replaced instance of the same route apart from its
/// predecessor: requests are keyed by `(ViewKey, req_id)`, so a frame from a
/// retired process can never touch the requests of the one that replaced it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct ViewKey {
    route: usize,
    pid: u32,
}

/// A frame from one `view.chan`, or the end of that channel.
enum ViewIn {
    /// One frame, muxed by the request id the scheduler allocated for that view.
    Frame { key: ViewKey, id: u32, frame: Frame },
    /// The view's end of the channel closed (or its process died).
    Closed { key: ViewKey },
}

/// A message from `ctl.chan`, or its failure.
enum CtlIn {
    /// One message and the descriptor that travelled with it, if any.
    Message(Ctl, Option<OwnedFd>),
    /// `ctl.chan` failed: the scheduler cannot run without init.
    Failed(SchedulerError),
}

mod admission;
mod admission_queue;
mod admit;
mod charge;
mod cost;
mod debt_cap;
mod dev_error;
mod dispatch;
mod expiry;
mod frames;
mod http_in;
mod learn;
mod lifecycle;
mod memory;
mod mounts;
mod pools;
mod request;
mod request_begin;
mod request_body;
mod request_route;
mod response;
mod retire;
mod run;
mod spawn;
mod static_body;
#[cfg(feature = "static")]
mod static_dispatch;
mod timers;
mod unowned;
mod view_reply;
mod views;
mod websocket;

use admission::{Admission, ViewSet};
use http_in::HttpReader;
use memory::MemSample;
use request::Request;
pub use run::run;
use websocket::{WS_KEY, WsPhase, WsStream};

struct Scheduler {
    cfg: SchedulerConfig,
    routes: Vec<RouteInfo>,
    table: RoutingTable,
    emit: Emit,
    /// Frames towards http, with its own writer task behind them.
    http_out: Outbound,
    /// The sender every view reader task clones.
    view_in: mpsc::Sender<ViewIn>,
    /// `ctl.chan` messages towards init, with its own task behind them.
    ctl_out: Outbound,
    /// The normalised `BLASTIT_SCRIPT_NAME` mount prefix (§6), if any.
    script_name: Option<String>,
    /// The file's static mounts, compiled for the longest-prefix match (§9.2).
    #[cfg(feature = "static")]
    mounts: MountTable,
    /// One root per mount, opened by [`run`] before the first request: a mount
    /// whose root cannot be opened exits the role.
    #[cfg(feature = "static")]
    mount_roots: Vec<Arc<StaticRoot>>,
    /// The sending half of the static read results, cloned into one blocking
    /// task per read.
    #[cfg(feature = "static")]
    static_in: mpsc::Sender<StaticRead>,
    started: Instant,
    counter: u64,
    /// Every request that has not been released yet, by http stream id.
    requests: HashMap<u32, Request>,
    /// Requests waiting for a worker slot, oldest first (§2.4's bounded FIFO)
    /// or in fair order (D5).
    queue: Admission,
    /// The one unrouted `--learn` request currently served (`R26`).
    learn_fallback_busy: bool,
    /// Unrouted `--learn` requests waiting for that one slot, oldest first.
    learn_fallback_queue: VecDeque<u32>,
    /// The live workers of each route: a pool, at most one `SPAWN` in flight
    /// (`ADR-0015`).
    pools: HashMap<usize, ViewSet>,
    /// The reload generation: bumped by every [`Ctl::Reload`], stamped on every
    /// `SPAWN` and on every worker a `SPAWNED` creates, so a worker born before
    /// the last reload is retired before it serves (§4.6).
    reload_epoch: u64,
    /// `(view, request id)` to http stream id: what a frame from a view means.
    dispatch: HashMap<(ViewKey, u32), u32>,
    /// Every nanosecond of CPU debited to a view's flows so far, `COST` frames
    /// and closes alike (ADR-0018 point 7). A view's kernel total is authoritative
    /// (see [`cost::kernel_closing_ns`]): what it exceeds this by is the view's
    /// unowned budget, which no client pays. Kept until the view is gone, because
    /// its last requests close after its process has left the pool.
    view_cpu: HashMap<ViewKey, cost::ViewCpu>,
    /// Worker slots in use: dispatched requests whose `DONE` has not arrived.
    slots: u32,
    /// Routes whose last spawn failed, and when they may be spawned again.
    backoff: HashMap<usize, Instant>,
    /// Monotonic counter behind the LRU cap.
    lru: u64,
    /// A `DRAIN` arrived: no new admission, no new spawns.
    draining: bool,
    /// When draining gives up on the requests that are left.
    drain_deadline: Option<Instant>,
    /// The drain is a reload's (`Ctl::ReloadDrain`): a request that was never
    /// dispatched is handed back to http (`Frame::Retry`) instead of answered `503`.
    /// A graceful shutdown's drain is never a reload's.
    reload_drain: bool,
    /// The save that does not load (`DEV_ERROR`, #643): the detail every request for a view
    /// is answered `500` with, from `Some` until `DEV_OK`. `Some("")` is a plain `500`.
    dev_error: Option<String>,
    /// A reload asked for the views to be replaced and none has been spawned since.
    /// While it is set, a route's wait for its first view keeps the queue timeout
    /// even in `blastit dev`, since that view is a held spawn, not a compile.
    reload_pending: bool,
    /// The websocket streams a drain ended, or found closing, whose http side has
    /// not yet reported its `WS_DISCONNECT`. The scheduler does not return while
    /// one is left, so a client still gets its close before the process exits
    /// (ADR-0018 point 8, `SIGTERM` sends `1001`).
    ws_closing: BTreeSet<u32>,
    /// When the fair queue's idle flows are collected next (D5). `None` while
    /// fair queuing is off, because a FIFO queue has no flows to collect.
    next_gc: Option<Instant>,
    /// §8 Sizing's derived view process cap, once init has proved the app is
    /// preloaded (see [`Scheduler::derive_view_cap`]).
    derived_view_cap: Option<u32>,
    /// Whether `derived_view_cap` came from a reading taken *after* the
    /// preload, which is the one §8 asks for.
    derived_after_preload: bool,
    /// §8 Sizing: the usage init reported once the app was preloaded, kept as
    /// the `used` of every later derivation of the cap.
    preload_used: Option<u64>,
    /// §8 Sizing: the last `(usage, ready views)` sample, which is what turns
    /// consecutive samples into a measured cost per view process.
    mem_sample: Option<MemSample>,
    /// §8 Sizing: the measured cost of one view process, a moving average
    /// clamped to at least `BLASTIT_VIEW_MEM_ESTIMATE`.
    measured_view_mem: Option<u64>,
    /// §8 Sizing: the `(estimate, cap)` pair the last `process.cap` event
    /// reported, so a change — and only a change — is logged.
    reported_cap: Option<(u64, u32)>,
    /// The most recent aggregate reading, with when it was taken. A spawn
    /// decision must not read the probe once per pump, so this is what
    /// [`Scheduler::memory`] serves until it is
    /// [`SchedulerConfig::memory_check_interval`] old.
    mem_reading: Option<(Instant, Option<u64>)>,
    /// When the memory high watermark is checked next (`None`: not watched).
    memory_check_at: Option<Instant>,
    /// http closed `http.chan`.
    http_closed: bool,
    /// Frames dropped because they named an unknown stream or request, or
    /// because a peer sent one the protocol does not allow there.
    dropped: u64,
}
