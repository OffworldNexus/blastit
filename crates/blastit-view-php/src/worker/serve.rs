//! The `view.chan` request loop: [`serve_forever`] reads `REQ_HEAD`, runs exactly
//! one request on the runtime, writes `RESP_END_COST` and `DONE`, and returns when
//! the channel ends or the runtime says the process must retire.

use std::io::{ErrorKind, Read};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::Instant;

use blastit_frame::{Decoder, DoneOutcome, Frame, HEADER_LEN, Limits, RequestCost};
use blastit_view::ViewError;
use blastit_view::wire::Writer;

use super::chan::ChanIo;
use super::runtime::PhpEmbedRuntime;

/// How much of the channel is read at once.
const READ_SIZE: usize = 64 * 1024;

/// Read one frame from `chan`, or `None` at a clean end of channel.
fn read_frame(
    chan: &mut UnixStream,
    decoder: &mut Decoder,
    buf: &mut [u8],
) -> Result<Option<(u32, Frame)>, ViewError> {
    loop {
        if let Some(frame) = decoder.next_frame()? {
            return Ok(Some(frame));
        }
        match chan.read(buf) {
            Ok(0) => return Ok(None),
            Ok(n) => decoder.push(&buf[..n]),
            Err(err)
                if matches!(
                    err.kind(),
                    ErrorKind::Interrupted | ErrorKind::WouldBlock | ErrorKind::TimedOut
                ) =>
            {
                continue;
            }
            Err(err)
                if matches!(
                    err.kind(),
                    ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted
                ) =>
            {
                return Ok(None);
            }
            Err(err) => return Err(ViewError::Io(err)),
        }
    }
}

/// Serve one PHP view process on `chan` until the scheduler's end closes.
///
/// Sends `READY` before reading anything, serves one request at a time, and
/// returns when the channel ends, when `runtime.recycle()` says the process
/// must retire (`max_requests`, a fatal bailout), or on a channel/protocol
/// error. The caller owns the process's exit code: a `max_requests` exit is a
/// clean `0`, which is what the supervisor's respawn expects.
///
/// # Errors
///
/// [`ViewError`]: the channel could not be read or written, the bytes are not a
/// frame stream, or the scheduler sent a frame a request may not receive.
pub fn serve_forever(
    chan: UnixStream,
    runtime: PhpEmbedRuntime,
    limits: Limits,
) -> Result<(), ViewError> {
    serve_loop(chan, limits, |io| runtime.serve(io), || runtime.recycle())
}

/// [`serve_forever`], with the two things the loop needs from the worker as
/// parameters: run one request, and say whether to retire.
///
/// It is private because the public seam is the concrete [`PhpEmbedRuntime`]
/// (`ADR-0016` decision 2): a worker process owns its loop, and there is no
/// cross-crate trait object left to implement. The two parameters are the whole
/// of the seam, and nothing outside this module can name it.
fn serve_loop(
    mut chan: UnixStream,
    limits: Limits,
    mut serve: impl FnMut(&mut ChanIo<'_>) -> RequestEnd,
    mut recycle: impl FnMut() -> bool,
) -> Result<(), ViewError> {
    let writer = Arc::new(Writer::new(chan.try_clone()?, limits));
    writer.write_frame(&Frame::Ready, 0)?;
    let mut decoder = Decoder::with_capacity(limits, limits.max_frame() + HEADER_LEN);
    let mut buf = vec![0u8; READ_SIZE];

    loop {
        let (id, head) = match read_frame(&mut chan, &mut decoder, &mut buf)? {
            None => return Ok(()),
            Some((id, Frame::ReqHead(head))) if id != 0 => (id, head),
            // A grant for a request that already ended: the scheduler may still
            // be spending its response credit when the last frame went out.
            // There is no window to add it to, so it is dropped.
            Some((_, Frame::Window { .. })) => continue,
            // A cancel for a request that already ended is stale scheduling
            // bookkeeping, not a channel failure: `DONE` already went out, so
            // there is nothing left to abort.
            Some((_, Frame::Cancel)) => continue,
            Some((_, other)) => {
                return Err(ViewError::Protocol(format!(
                    "a PHP view may not receive {} before a REQ_HEAD",
                    blastit_view::frame_kind(&other)
                )));
            }
        };
        let mut io = ChanIo::new(head, id, &writer, &mut chan, &mut decoder, &mut buf);
        let started = Instant::now();
        let mut end = serve(&mut io);
        let wall_ns = started.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64;
        // A runtime that did not read the whole body (a PHP script killed
        // before it looked at it) must not leave `REQ_BODY`/`REQ_END` queued:
        // the next frame on the channel has to be the next `REQ_HEAD`.
        io.drain_body();
        if let Some(err) = io.error.take() {
            return Err(err);
        }
        // A client disconnect is not the view's failure. The scheduler has
        // already abandoned this stream and is waiting for `DONE` to release
        // the slot; the response is reported as aborted and the process goes on
        // to the next request. Only a broken channel ends the loop (above).
        if io.cancelled {
            end.outcome = DoneOutcome::Aborted;
        }
        io.cost().map_err(ViewError::Io)?;
        writer.write_frame(
            &Frame::RespEndCost {
                cost: RequestCost::new(wall_ns, end.cpu_ns),
            },
            id,
        )?;
        writer.write_frame(
            &Frame::Done {
                outcome: end.outcome,
            },
            id,
        )?;
        if recycle() {
            return Ok(());
        }
    }
}

/// How one dispatched request ended.
///
/// The same two facts `RESP_END`/`RESP_END_COST` and `DONE` carry: how the
/// request ended — completed, abandoned, errored, or bailed out of a handler
/// that never returned (`DoneOutcome::Bailed`) — and what the request
/// cost in CPU time. The wall time on the wire is the transport's business, and
/// the scheduler ignores it (`R18`), so it is not here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestEnd {
    /// What to report in `DONE`, which is what frees the scheduler's slot.
    pub outcome: DoneOutcome,
    /// The request's CPU time, or `None` when the runtime could not measure it.
    ///
    /// Absent is not zero: a measurement of zero is a claim about the request,
    /// and a runtime with no readable clock (`CLOCK_PROCESS_CPUTIME_ID` here)
    /// makes no claim at all. The scheduler charges a `None` as its kernel
    /// floor, never as zero (`ADR-0009`).
    pub cpu_ns: Option<u64>,
}

impl RequestEnd {
    /// A request that ended with `outcome` and cost `cpu_ns`.
    #[must_use]
    pub const fn new(outcome: DoneOutcome, cpu_ns: Option<u64>) -> Self {
        Self { outcome, cpu_ns }
    }
}
