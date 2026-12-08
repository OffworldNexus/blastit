//! One request's view of `view.chan` ([`ChanIo`]): the transport the runtime
//! writes its response through, and the only place a request's frames are read
//! and applied while it runs.

use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::Arc;

use blastit_frame::{Decoder, Frame, ReqHead, RespHead};
use blastit_view::ViewError;
use blastit_view::cost::{SendMeter, write_cost};
use blastit_view::flow::Flow;
use blastit_view::stream::{OUTPUT_LINE_CAP, OutputStream};
use blastit_view::wire::Writer;

/// One request's view of `view.chan`: the transport the runtime writes through.
///
/// Every method is a frame or a flow-control operation on `view.chan` —
/// `REQ_BODY`/`WINDOW` for the request body, `RESP_HEAD`, `RESP_BODY` and the
/// response window for the answer — so the runtime never holds a socket, a file
/// descriptor or a scheduler handle, and cannot write to another request's
/// stream. It is a concrete type, not an interface: `serve_loop` builds exactly
/// one per dispatched request and hands it to `PhpEmbedRuntime::serve`, and
/// there is no second implementation for a trait to abstract over.
///
/// The fields are private and nothing outside this module can build one — the
/// type does not leave `worker.rs`: a request's stream, its decoder and the
/// process's one [`Writer`] are the loop's to hand out, so a `ChanIo` cannot be
/// fabricated for a stream that is not a `view.chan`.
///
/// The response is written through the process's one [`Writer`], one frame at
/// a time. Reads and writes are sequential — one request is in flight — so a
/// write that runs out of credit reads the next `WINDOW` itself.
pub(super) struct ChanIo<'a> {
    head: ReqHead,
    id: u32,
    writer: &'a Writer,
    flow: Arc<Flow>,
    chan: &'a mut UnixStream,
    decoder: &'a mut Decoder,
    buf: &'a mut [u8],
    /// Request body bytes received but not yet handed to the runtime.
    pending: Vec<u8>,
    /// `REQ_END` arrived.
    ended: bool,
    /// `RESP_HEAD` went out.
    head_sent: bool,
    /// The scheduler sent `CANCEL`: the client is gone. The rest of this
    /// request's response is dropped, but the process keeps serving — a
    /// disconnect must not cost a fork and a `php_module_startup`.
    pub(super) cancelled: bool,
    /// The first channel/protocol error, reported once `serve` returns: the
    /// runtime has no way to return it, and a broken channel ends the view.
    pub(super) error: Option<ViewError>,
    /// The CPU this request spent since its last send, for `COST` (ADR-0018).
    meter: SendMeter,
}

impl<'a> ChanIo<'a> {
    /// A fresh per-request channel: nothing pending, no head sent, no error.
    pub(super) fn new(
        head: ReqHead,
        id: u32,
        writer: &'a Writer,
        chan: &'a mut UnixStream,
        decoder: &'a mut Decoder,
        buf: &'a mut [u8],
    ) -> Self {
        Self {
            head,
            id,
            writer,
            flow: Flow::new(),
            chan,
            decoder,
            buf,
            pending: Vec::new(),
            ended: false,
            head_sent: false,
            cancelled: false,
            error: None,
            meter: SendMeter::new(thread_cpu_ns()),
        }
    }

    /// The next frame, remembering a broken channel as the request's error.
    fn next(&mut self) -> io::Result<(u32, Frame)> {
        loop {
            match self.decoder.next_frame() {
                Ok(Some(frame)) => return Ok(frame),
                Ok(None) => {}
                Err(err) => return Err(self.fail(ViewError::Frame(err))),
            }
            match self.chan.read(self.buf) {
                Ok(0) => {
                    return Err(self.fail(ViewError::Io(io::Error::from(ErrorKind::UnexpectedEof))));
                }
                Ok(n) => self.decoder.push(&self.buf[..n]),
                Err(err)
                    if matches!(
                        err.kind(),
                        ErrorKind::Interrupted | ErrorKind::WouldBlock | ErrorKind::TimedOut
                    ) => {}
                Err(err) => return Err(self.fail(ViewError::Io(err))),
            }
        }
    }

    /// Records `err` as the request's outcome and returns the `io::Error` the
    /// runtime sees. The first error wins.
    fn fail(&mut self, err: ViewError) -> io::Error {
        let message = err.to_string();
        self.error.get_or_insert(err);
        io::Error::other(message)
    }

    /// Credits `bytes` of already-received request body back to the scheduler,
    /// refusing more than the window allows.
    fn credit_back(&mut self, bytes: usize) -> io::Result<()> {
        if !self.flow.body_received(bytes) {
            let message = format!("request {} sent more body than its credit window", self.id);
            return Err(self.fail(ViewError::Protocol(message)));
        }
        self.flow.body_granted(bytes);
        let granted = u32::try_from(bytes).unwrap_or(u32::MAX);
        self.writer
            .write_frame(&Frame::Window { bytes: granted }, self.id)
            .map_err(|err| self.fail(err.into()))
    }

    /// Consume whatever request body the runtime left unread, so the next frame
    /// on the channel is the next `REQ_HEAD`.
    ///
    /// A PHP script that dies before reading its input leaves `REQ_BODY` and
    /// `REQ_END` queued; without this the next request's dispatch would read
    /// them as its own and the whole view would fail. The bytes are credited
    /// back as they are dropped, exactly as a reader would, so the scheduler's
    /// sender is never left waiting.
    pub(super) fn drain_body(&mut self) {
        while !self.ended && self.error.is_none() {
            let (id, frame) = match self.next() {
                Ok(frame) => frame,
                Err(_) => return,
            };
            if id != self.id {
                // A cancel for a request that already ended is stale scheduling
                // bookkeeping; every other foreign frame is a protocol violation.
                if matches!(frame, Frame::Cancel) {
                    continue;
                }
                let message = format!(
                    "a frame for request {id} arrived while request {} was running",
                    self.id
                );
                self.fail(ViewError::Protocol(message));
                return;
            }
            match frame {
                Frame::ReqBody(bytes) => {
                    if self.credit_back(bytes.len()).is_err() {
                        return;
                    }
                }
                Frame::ReqEnd => self.ended = true,
                Frame::Cancel => {
                    // The stream is abandoned; nothing more of its body will be
                    // read, and the next frame is the next request's.
                    let _ = self.cancel();
                    return;
                }
                Frame::Window { bytes } => self.flow.response().grant(bytes),
                other => {
                    let message = format!(
                        "unexpected {} while draining a request body",
                        blastit_view::frame_kind(&other)
                    );
                    self.fail(ViewError::Protocol(message));
                    return;
                }
            }
        }
    }

    /// Records the scheduler's `CANCEL`: the client is gone, so the response is
    /// abandoned but the view stays alive.
    ///
    /// This is deliberately **not** [`ChanIo::fail`]: a cancel is an ordinary
    /// event in a request's life, while `error` means the channel itself is
    /// broken and the process must retire.
    fn cancel(&mut self) -> io::Error {
        self.flow.response().close();
        self.cancelled = true;
        self.ended = true;
        io::Error::other("the scheduler cancelled the request")
    }

    /// Reads one inbound frame and applies it while waiting for response credit.
    fn pump(&mut self) -> io::Result<()> {
        let (id, frame) = self.next()?;
        if id != self.id {
            if matches!(frame, Frame::Cancel) {
                return Ok(());
            }
            return Err(self.fail(ViewError::Protocol(format!(
                "a frame for request {id} arrived while request {} was running",
                self.id
            ))));
        }
        match frame {
            Frame::Window { bytes } => {
                self.flow.response().grant(bytes);
                Ok(())
            }
            Frame::ReqBody(bytes) => self.credit_back(bytes.len()),
            Frame::ReqEnd => {
                self.ended = true;
                Ok(())
            }
            Frame::Cancel => Err(self.cancel()),
            other => Err(self.fail(ViewError::Protocol(format!(
                "unexpected {} during a PHP request",
                blastit_view::frame_kind(&other)
            )))),
        }
    }
}

impl ChanIo<'_> {
    /// The head the scheduler dispatched.
    pub(super) fn head(&self) -> &ReqHead {
        &self.head
    }

    /// Read request-body bytes.
    ///
    /// Returns the number of bytes read, or `Ok(0)` when the body has ended.
    /// Paced by the request-body credit window (§3.1): a runtime that reads
    /// slowly is granted more credit slowly, so a slow application slows its
    /// own client and no one else. Consuming bytes is what returns the credit.
    ///
    /// # Errors
    ///
    /// The channel could not be read, the stream was cancelled, or the body
    /// exceeded its window.
    pub(super) fn read_body(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.pending.is_empty() && !self.ended {
            let (id, frame) = self.next()?;
            if id != self.id {
                if matches!(frame, Frame::Cancel) {
                    continue;
                }
                return Err(self.fail(ViewError::Protocol(format!(
                    "a frame for request {id} arrived while request {} was running",
                    self.id
                ))));
            }
            match frame {
                Frame::ReqBody(bytes) => {
                    if !self.flow.body_received(bytes.len()) {
                        return Err(self.fail(ViewError::Protocol(format!(
                            "request {} sent more body than its credit window",
                            self.id
                        ))));
                    }
                    self.pending.extend_from_slice(&bytes);
                }
                Frame::ReqEnd => self.ended = true,
                Frame::Window { bytes } => self.flow.response().grant(bytes),
                Frame::Cancel => return Err(self.cancel()),
                other => {
                    return Err(self.fail(ViewError::Protocol(format!(
                        "unexpected {} while reading a request body",
                        blastit_view::frame_kind(&other)
                    ))));
                }
            }
        }
        let n = buf.len().min(self.pending.len());
        if n == 0 {
            return Ok(0);
        }
        buf[..n].copy_from_slice(&self.pending[..n]);
        self.pending.drain(..n);
        // Consuming bytes is what returns the credit (§3.1).
        self.flow.body_granted(n);
        let granted = u32::try_from(n).unwrap_or(u32::MAX);
        self.writer
            .write_frame(&Frame::Window { bytes: granted }, self.id)
            .map_err(|err| self.fail(err.into()))?;
        Ok(n)
    }

    /// Send the response head.
    ///
    /// At most once per request: the head must precede the body, and a second
    /// head is a protocol error the transport refuses.
    ///
    /// # Errors
    ///
    /// The frame could not be encoded or written, or the stream was cancelled.
    pub(super) fn write_head(&mut self, head: RespHead) -> io::Result<()> {
        // A cancelled client has nowhere to receive a head; the shim is told
        // the write succeeded so it finishes tidily instead of panicking the
        // request path.
        if self.cancelled {
            return Ok(());
        }
        if self.head_sent {
            return Err(self.fail(ViewError::Protocol(
                "RESP_HEAD was written twice for one request".to_string(),
            )));
        }
        self.cost()?;
        self.writer
            .write_frame(&Frame::RespHead(head), self.id)
            .map_err(|err| self.fail(err.into()))?;
        self.head_sent = true;
        Ok(())
    }

    /// `COST` for the CPU this request spent since its last send (ADR-0018).
    ///
    /// Sent right before each send the request makes: the head, each body
    /// chunk, and the final `RESP_END_COST`. Nothing goes out when the thread
    /// clock gave no new CPU.
    pub(super) fn cost(&mut self) -> io::Result<()> {
        let cpu_ns = self.meter.take(thread_cpu_ns());
        write_cost(self.writer, self.id, cpu_ns).map_err(|err| self.fail(err.into()))
    }

    /// Write response-body bytes.
    ///
    /// Paced by the response credit window (§3.1): a runtime that has spent its
    /// credit blocks here until the scheduler grants more, as it would on a
    /// slow client's socket, rather than buffering without bound. A cancelled
    /// stream wakes the write and reports it as an error.
    ///
    /// # Errors
    ///
    /// The channel could not be written, or the stream was cancelled.
    pub(super) fn write_body(&mut self, data: &[u8]) -> io::Result<()> {
        // Nothing of an abandoned response reaches the channel; the runtime
        // still gets `Ok` so PHP can unwind normally.
        if self.cancelled {
            return Ok(());
        }
        // The head must precede the body (the same rule `RESP_HEAD` documents
        // on the wire); a runtime that writes a body first is a bug, and the
        // scheduler would refuse the frame anyway.
        if !self.head_sent {
            return Err(self.fail(ViewError::Protocol(
                "RESP_BODY before RESP_HEAD".to_string(),
            )));
        }
        let mut sent = 0;
        while sent < data.len() {
            if self.cancelled {
                return Ok(());
            }
            let want = (data.len() - sent).min(self.writer.max_payload());
            match self.flow.response().try_take(want) {
                Some(0) => {
                    if self.cancelled {
                        return Ok(());
                    }
                    return Err(self.fail(ViewError::Protocol(
                        "the response window closed before the body was written".to_string(),
                    )));
                }
                Some(taken) => {
                    self.cost()?;
                    let chunk = data[sent..sent + taken].to_vec();
                    self.writer
                        .write_frame(&Frame::RespBody(chunk), self.id)
                        .map_err(|err| self.fail(err.into()))?;
                    sent += taken;
                }
                // No credit yet: read the next WINDOW (or CANCEL).
                None => {
                    if let Err(err) = self.pump() {
                        // A cancel is not a failed write: the client is gone,
                        // and the shim must finish the request tidily rather
                        // than see an aborted output (which would look like a
                        // fatal bailout and retire the worker).
                        if self.cancelled {
                            return Ok(());
                        }
                        return Err(err);
                    }
                }
            }
        }
        Ok(())
    }

    /// Record one line of the runtime's own output.
    ///
    /// Not the response: this is the runtime's `STDOUT`/`STDERR` — PHP's output
    /// outside the response — where a Zend notice goes. At most
    /// [`OUTPUT_LINE_CAP`] bytes of each line are kept, so one huge `echo`
    /// cannot bury the log it lands in, and an output error never fails the
    /// request: losing a diagnostic line is better than failing a response that
    /// was otherwise fine.
    pub(super) fn output(&mut self, stream: OutputStream, line: &str) {
        // The shim already bounds a log line; the contract is the cap, and one
        // huge `echo` outside the response must not bury the log either.
        let capped = capped_line(line);
        let _ = match stream {
            OutputStream::Stdout => writeln!(io::stdout(), "{capped}"),
            OutputStream::Stderr => writeln!(io::stderr(), "{capped}"),
        };
    }

    /// Cuts the response off: `RESP_ABORT` with `reason`, for a response whose
    /// head went out and that cannot finish. The scheduler reports it `view_died`
    /// with the status the head carried. A cancelled client has nothing to
    /// receive the cut, so nothing is sent for it.
    ///
    /// # Errors
    ///
    /// The frame could not be encoded or written.
    pub(super) fn abort(&mut self, reason: &str) -> io::Result<()> {
        if self.cancelled {
            return Ok(());
        }
        self.writer
            .write_frame(
                &Frame::RespAbort {
                    reason: reason.to_owned(),
                },
                self.id,
            )
            .map_err(|err| self.fail(err.into()))
    }

    /// Push everything written so far onto the channel.
    ///
    /// Called once, at the end of a request, so the response a runtime reports
    /// is on the wire before the caller closes the request with
    /// `RESP_END`/`DONE`.
    ///
    /// # Errors
    ///
    /// The channel could not be written, or the stream was cancelled.
    pub(super) fn flush_response(&mut self) -> io::Result<()> {
        // Every frame is written synchronously, so there is nothing buffered:
        // the response is on the wire before `serve` returns.
        Ok(())
    }
}

/// The calling thread's CPU time in nanoseconds (`CLOCK_THREAD_CPUTIME_ID`),
/// which is what `COST` reports (ADR-0018). A request runs on the thread that
/// reads this, so its CPU is this thread's.
///
/// Clock mix: `COST` is this thread's clock, while the request's total in
/// `RESP_END_COST` is the shim's `CLOCK_PROCESS_CPUTIME_ID` delta over the same
/// request. The worker is single-threaded, so the two are equal. Were they ever
/// to differ, the close debits only what the total exceeds the streamed `COST`
/// by (saturating): a total below the streamed CPU adds nothing, so no CPU is
/// debited twice.
fn thread_cpu_ns() -> Option<u64> {
    let time = rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
    let secs = u64::try_from(time.tv_sec).ok()?;
    let nanos = u64::try_from(time.tv_nsec).ok()?;
    secs.checked_mul(1_000_000_000)?.checked_add(nanos)
}

/// The first [`OUTPUT_LINE_CAP`] bytes of a log line, cut on a character
/// boundary so a multi-byte character is never split.
fn capped_line(line: &str) -> &str {
    let mut end = 0;
    for ch in line.chars() {
        let next = end + ch.len_utf8();
        if next > OUTPUT_LINE_CAP {
            break;
        }
        end = next;
    }
    &line[..end]
}
