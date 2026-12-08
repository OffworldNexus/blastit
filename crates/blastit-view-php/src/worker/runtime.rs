//! One PHP worker process's runtime: [`PhpEmbedRuntime`] loads `libphp` and the
//! shim, and `serve` runs one dispatched request against them. The request
//! environment is `request`, the loaded-file report is `report`, and the channel
//! transport is `chan`.

use std::io;
use std::sync::Mutex;

use blastit_frame::{DoneOutcome, RespHead};
use blastit_php_sapi::abi::{OUTCOME_BAILOUT, OUTCOME_OK};
use blastit_php_sapi::loader::bailed_out;
use blastit_php_sapi::{FileSink, Loaded, SharedObject, Sink};
use blastit_view::loaded::LoadedReport;
use blastit_view::stream::OutputStream;
use blastit_view::sync::lock;

use super::chan::ChanIo;
use super::config::{PhpError, PhpRuntimeConfig};
use super::report::PhpFileReport;
use super::request::Prepared;
use super::serve::RequestEnd;
use crate::pinning::verify_entry;

/// How much request body is read per `read_body` call.
const BODY_READ: usize = 64 * 1024;

/// The reason a response a fatal error cut off after its head is aborted with.
const FATAL_AFTER_HEAD: &str = "the script failed after the response head was sent";

/// The state of the one PHP process this runtime owns.
struct PhpWorker {
    /// The loaded `libphp` + shim and its vtable.
    handle: Loaded,
    /// Requests served so far, for `max_requests`.
    served: u32,
    /// Set when a request bailed out: the interpreter is suspect, so the worker
    /// retires instead of serving another.
    bailed: bool,
}

/// `entrypoint php`'s worker: NTS `libphp` behind the shim's vtable.
pub struct PhpEmbedRuntime {
    /// The process-wide handle. `Mutex` because `serve` takes `&self` (the
    /// scheduler's request path never owns the runtime) and `libphp` is not
    /// re-entrant.
    worker: Mutex<PhpWorker>,
    /// What every request is built from.
    cfg: PhpRuntimeConfig,
    /// The dev-only loaded-file report. `None` in production,
    /// with reload off, and for a shim whose optional file sink is absent — in
    /// which case every request path below is the one it always was.
    report: Option<PhpFileReport>,
}

impl PhpEmbedRuntime {
    /// Loads `libphp` and the shim, runs `php_module_startup`, and returns the
    /// ready runtime — or a boot refusal.
    ///
    /// This is the production boot: no loaded-file report, no datagram socket,
    /// no reporting work on any request.
    ///
    /// # Errors
    ///
    /// [`PhpError::Config`] for a configuration [`PhpRuntimeConfig::validate`]
    /// refuses, and [`PhpError::Load`] for every linkage/ABI refusal. Nothing
    /// here touches the network, and a failure leaves no module started.
    pub fn load(
        libphp: SharedObject,
        shim: SharedObject,
        cfg: PhpRuntimeConfig,
    ) -> Result<Self, PhpError> {
        Self::load_reporting(libphp, shim, cfg, None)
    }

    /// [`PhpEmbedRuntime::load`], plus the dev-only loaded-file report
    /// (`ADR-0014`).
    ///
    /// `report` is the write end of this view's report socketpair — created
    /// before the fork by whoever forks the view — and `None`
    /// is production and `--no-reload`: no socket, no reader, no report, and not
    /// one byte of extra work per request.
    ///
    /// A shim without the optional `blastit_php_file_sink_install` symbol, or
    /// one that refuses it, keeps that `None` behaviour exactly: this is an
    /// **addition** to the ABI, never a requirement of it, so a PHP build or
    /// shim from before it must serve as it always did.
    ///
    /// # Errors
    ///
    /// Exactly what [`PhpEmbedRuntime::load`] returns.
    pub fn load_reporting(
        libphp: SharedObject,
        shim: SharedObject,
        cfg: PhpRuntimeConfig,
        report: Option<LoadedReport>,
    ) -> Result<Self, PhpError> {
        cfg.validate().map_err(PhpError::Config)?;
        let mut handle = Loaded::load(libphp, shim)?;
        handle.worker_init(&cfg.ini, &cfg.view_tmp)?;
        let report = report.and_then(|report| {
            let report = PhpFileReport::new(report)?;
            // The sink is handed to the loader, which owns it (a `Box` it keeps
            // for the process) and is the only thing that can name the address
            // the shim holds. Both `NoSink` cases are silent by design — a shim
            // without the optional symbol, or one that refuses it — and neither
            // is a load failure: the worker then runs exactly as a production
            // one does.
            handle
                .install_file_sink(FileSink::new())
                .ok()
                .map(|_installed| report)
        });
        Ok(Self {
            worker: Mutex::new(PhpWorker {
                handle,
                served: 0,
                bailed: false,
            }),
            cfg,
            report,
        })
    }

    /// The host `libphp`'s version string (`"8.4.27"`), for the boot log.
    #[must_use]
    pub fn php_version(&self) -> String {
        lock(&self.worker).handle.php_version().to_owned()
    }
}

impl PhpEmbedRuntime {
    /// Runs one dispatched request to completion.
    ///
    /// Blocking, on the transport's request thread, with `&self`: the
    /// process-wide handle is taken behind a lock, because `libphp` is not
    /// re-entrant and an NTS worker runs one request per OS process. The
    /// response is written through `io` before this returns; the loop that owns
    /// the channel writes `RESP_END_COST` and `DONE` from the [`RequestEnd`].
    ///
    /// The entry pin is re-checked **here**, before the body is read and before
    /// `libphp` opens `SCRIPT_FILENAME` (`ADR-0010` §3): a mismatch
    /// answers an empty `500` with the sentence on the worker's stderr, never in
    /// the response.
    ///
    /// Called only by this module's loop ([`super::serve::serve_forever`] via `serve_loop`):
    /// the request stream is the loop's to hand out, so the runtime is never a
    /// second owner of it and nothing outside this crate can drive one.
    pub(super) fn serve(&self, io: &mut ChanIo<'_>) -> RequestEnd {
        if let Err(sentence) = verify_entry(&self.cfg.route, &self.cfg.entry, self.cfg.pin) {
            return refuse(io, &sentence);
        }
        let req = io.head().clone();
        let mut worker = lock(&self.worker);
        worker.served = worker.served.saturating_add(1);
        let mut prepared = match Prepared::new(&self.cfg, &req) {
            Ok(prepared) => prepared,
            Err(message) => {
                io.output(OutputStream::Stderr, &message);
                return RequestEnd::new(DoneOutcome::Errored, None);
            }
        };

        // The C ABI takes one body slice, so the whole body is read first. The
        // request-body window (plus the `WINDOW` frames `read_body` sends as it
        // consumes) paces the sender; `max_body_bytes` is the worker's own
        // bound, checked before a byte is appended.
        let body = match read_body(io, self.cfg.max_body_bytes) {
            Ok(body) => body,
            Err(BodyError::TooLarge) => {
                io.output(
                    OutputStream::Stderr,
                    &format!(
                        "php: request body is larger than {} bytes",
                        self.cfg.max_body_bytes
                    ),
                );
                worker.bailed = true;
                return RequestEnd::new(DoneOutcome::Errored, None);
            }
            Err(BodyError::Io(err)) => {
                io.output(
                    OutputStream::Stderr,
                    &format!("php: reading the body: {err}"),
                );
                return RequestEnd::new(DoneOutcome::Aborted, None);
            }
        };

        prepared.set_body_length(body.len());
        let entries = prepared.entries();
        // The shim's snapshot is per request; this drops the last one. The cell
        // is the loader's, so this is the same address the shim was handed —
        // never a second owner of it.
        if let Some(report) = &self.report
            && let Some(sink) = worker.handle.file_sink()
        {
            report.begin(sink);
        }
        let mut sink = PhpSink {
            io,
            headers: Vec::new(),
            header_bytes: 0,
            head_sent: false,
            abort: false,
        };
        let result = worker
            .handle
            .request(&prepared.view(&entries, &body), &mut sink);
        let head_sent = sink.head_sent;
        drop(sink);
        // The contract says `flush_response` runs once, at the end, before the
        // caller closes the request; a flush that fails means the response did
        // not reach the wire.
        let flushed = io.flush_response();

        let (outcome, retire, cpu_ns) = match &result {
            Ok(result) => {
                let (outcome, retire) = ended(result, head_sent);
                (outcome, retire, cpu(result))
            }
            Err(err) => {
                io.output(OutputStream::Stderr, &format!("php: {err}"));
                (DoneOutcome::Errored, true, None)
            }
        };
        let outcome = if flushed.is_err() {
            DoneOutcome::Aborted
        } else {
            outcome
        };
        // A fatal after the client was given a response cannot end as a completed
        // one: part of it is out, so it is cut (`RESP_ABORT`) before the close, and
        // `DONE { Bailed }` still retires the worker after it. The shim reports the
        // fatal only when the response had begun, so a bare `500` never reaches
        // here (#647).
        let fatal = matches!(&result, Ok(result) if bailed_out(result) && result.fatal != 0);
        if fatal && head_sent && matches!(outcome, DoneOutcome::Bailed) {
            // A cancelled client has nothing to receive the cut: `abort` skips it.
            let _ = io.abort(FATAL_AFTER_HEAD);
        }
        // What this request loaded, reported after the response is
        // on the wire and before `DONE` — so it names exactly the files the
        // response depended on, and a reporting failure can only ever lose a
        // report, never change this request's outcome.
        if let Some(report) = &self.report
            && let Some(sink) = worker.handle.file_sink()
        {
            report.finish(sink);
        }
        worker.bailed |= retire;
        RequestEnd::new(outcome, cpu_ns)
    }

    /// Whether the worker must exit now instead of taking another request.
    ///
    /// A fatal bailout left the interpreter in a state it cannot reuse, and
    /// `max_requests` is the boot's recycling rule; the supervisor respawns
    /// lazily, and a `max_requests` exit is a clean `0`.
    #[must_use]
    pub fn recycle(&self) -> bool {
        let worker = lock(&self.worker);
        should_recycle(worker.bailed, worker.served, self.cfg.max_requests)
    }
}

/// The answer a per-request refusal gets: an empty `500` and the sentence on
/// the worker's stderr.
///
/// The reason belongs in the log, not in an answer a client can steer. The
/// outcome is `Completed` when the empty head reached the wire: the request was
/// answered, just not with the application's output.
fn refuse(io: &mut ChanIo<'_>, sentence: &str) -> RequestEnd {
    io.output(OutputStream::Stderr, sentence);
    let head = RespHead {
        status: 500,
        reason: Vec::new(),
        headers: Vec::new(),
    };
    let outcome = match io.write_head(head).and_then(|()| io.flush_response()) {
        Ok(()) => DoneOutcome::Completed,
        Err(_) => DoneOutcome::Aborted,
    };
    RequestEnd::new(outcome, None)
}

/// What `serve` reports for one shim result: the `DONE` outcome, and whether
/// the worker must retire because the handler bailed out of a request.
///
/// The return value of `php_execute_script` (and the shim's
/// `contained` flag) is the only thing that separates a `500` an app answered
/// from a `500` a dying handler left behind — both travel as a real
/// `RESP_HEAD`. The handler that bailed never returned, so its request is
/// [`DoneOutcome::Bailed`]; one that answered and returned is a completed
/// request whatever its status.
fn ended(result: &blastit_php_sapi::abi::ResultV1, head_sent: bool) -> (DoneOutcome, bool) {
    if bailed_out(result) {
        // A contained `exit()`/`die()`/fatal: the interpreter is left in a
        // state the worker cannot reuse, so it retires after this request.
        (DoneOutcome::Bailed, true)
    } else if result.outcome == OUTCOME_BAILOUT {
        // A shim reporting a bailout it says it did not contain is a shim this
        // side does not trust: report it as a failure, never as `Bailed`.
        (DoneOutcome::Errored, true)
    } else if result.outcome == OUTCOME_OK && head_sent {
        (DoneOutcome::Completed, false)
    } else {
        // No head reached the client: the request was never answered.
        (DoneOutcome::Errored, false)
    }
}

/// The worker's retirement rule: a fatal bailout, or `max_requests` served.
///
/// Split out so the rule is testable without a loaded `libphp`: the two
/// reasons the process must exit are the interpreter's state and its request
/// count, and nothing else.
fn should_recycle(bailed: bool, served: u32, max_requests: u32) -> bool {
    bailed || served >= max_requests
}

/// Why [`read_body`] stopped early.
#[derive(Debug)]
enum BodyError {
    /// The body is larger than the worker's budget.
    TooLarge,
    /// The channel failed while reading the body.
    Io(io::Error),
}

/// Reads the whole request body into one buffer, refusing more than `max`.
///
/// The C ABI takes a single `body` slice, so buffering is not optional; this is
/// the one place that bounds it.
fn read_body(io: &mut ChanIo<'_>, max: usize) -> Result<Vec<u8>, BodyError> {
    let mut body = Vec::new();
    let mut buf = vec![0u8; BODY_READ];
    loop {
        match io.read_body(&mut buf) {
            Ok(0) => return Ok(body),
            Ok(n) => {
                if body.len().saturating_add(n) > max {
                    return Err(BodyError::TooLarge);
                }
                body.extend_from_slice(&buf[..n]);
            }
            Err(err) => return Err(BodyError::Io(err)),
        }
    }
}

/// The CPU time a request claims, or `None` when the shim could not read the
/// clock (a zero is "no report", never "free").
fn cpu(result: &blastit_php_sapi::abi::ResultV1) -> Option<u64> {
    (result.cpu_ns > 0).then_some(result.cpu_ns)
}

/// A `ResponseSink` for the shim: headers accumulate until the end-of-head
/// marker, the body streams straight through the request's [`ChanIo`]
/// transport, and logs become the worker's stderr.
struct PhpSink<'a, 'io> {
    io: &'a mut ChanIo<'io>,
    headers: Vec<(Vec<u8>, Vec<u8>)>,
    /// Bytes the accumulated header lines hold, for the cap.
    header_bytes: usize,
    head_sent: bool,
    abort: bool,
}

/// The most response headers one request may send.
///
/// A script in a loop can emit headers without bound; each one is a `Vec` pair
/// held until the end-of-head marker. 256 is far above any real framework and
/// small enough that the buffer is bounded by construction.
const MAX_HEADERS: usize = 256;

/// The most bytes the accumulated response headers may hold.
const MAX_HEADER_BYTES: usize = 64 * 1024;

impl Sink for PhpSink<'_, '_> {
    fn head(&mut self, status: i32, name: Option<&[u8]>, value: &[u8]) -> bool {
        let Some(name) = name else {
            // The end-of-head marker: always sent, always carries the status.
            if self.head_sent {
                return true;
            }
            let status = u16::try_from(status).unwrap_or(500);
            let status = if (100..=999).contains(&status) {
                status
            } else {
                500
            };
            let head = RespHead {
                status,
                reason: Vec::new(),
                headers: std::mem::take(&mut self.headers),
            };
            if self.io.write_head(head).is_err() {
                self.abort = true;
            }
            self.head_sent = true;
            return !self.abort;
        };
        if self.head_sent {
            return true;
        }
        // Cap the buffer: past either limit the response is abandoned rather
        // than grown, and the C side stops sending headers.
        if self.headers.len() >= MAX_HEADERS
            || self
                .header_bytes
                .saturating_add(name.len())
                .saturating_add(value.len())
                > MAX_HEADER_BYTES
        {
            self.abort = true;
            return false;
        }
        self.header_bytes += name.len() + value.len();
        self.headers.push((name.to_vec(), value.to_vec()));
        true
    }

    fn body(&mut self, data: &[u8]) -> bool {
        if !data.is_empty() && self.io.write_body(data).is_err() {
            self.abort = true;
        }
        !self.abort
    }

    fn log(&mut self, _level: i32, line: &str) {
        self.io.output(OutputStream::Stderr, line);
    }
}
