//! Relaying one response to the client, frame by frame (ARCHITECTURE.md §3.2).

use std::time::Duration;

use blastit_frame::{Frame, INITIAL_WINDOW};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::time::{Instant, timeout_at};

use super::Conn;
use crate::chan::Stream;
use crate::error::HttpError;
use crate::head::{RequestHead, Version};
use crate::response::{self, Framing};

/// Response-body credit, in bytes, at or below which the connection grants the
/// view what it has written.
///
/// A `WINDOW` is a whole frame in each direction and a wakeup at each end, so
/// the connection lets a view's credit run down toward this mark before topping
/// it back up, rather than returning every byte the moment it is written: a
/// response whose body stays far below it never costs a `WINDOW` at all. It is
/// the same 64 KiB batch as before — [`INITIAL_WINDOW`] is measured in orders
/// above it — which leaves the view ~960 KiB of batching between grants and,
/// at the mark itself, 64 KiB of credit: far more than the round trip over the
/// local socketpair that separates the two ends, so a grant that is still in
/// flight cannot leave the view waiting for it.
const WINDOW_LOW_WATER: u64 = 64 * 1024;

/// What to do once a response is finished.
pub(super) enum Relay {
    /// The response is complete and the connection may carry another request.
    KeepAlive,
    /// The response is complete, but the connection must close.
    Close,
    /// The client can no longer be served: close without finishing.
    Abort,
}

/// The response being written for the request in flight.
struct Resp {
    framing: Framing,
    head_written: bool,
    written: u64,
    close: bool,
}

impl Resp {
    fn new() -> Self {
        Self {
            framing: Framing::None,
            head_written: false,
            written: 0,
            close: false,
        }
    }
}

impl<IO> Conn<'_, IO>
where
    IO: AsyncRead + AsyncWrite + Unpin,
{
    /// Relay the response frames of a request to the client.
    ///
    /// `force_close` is set when the scheduler answered before the upload
    /// finished: the answer carries `Connection: close` whatever the request or
    /// the view asked for, and the socket is closed right after it (`R13`).
    ///
    /// The response head is written into the connection's scratch buffer,
    /// which the request body path has finished with by now. The buffer is
    /// taken out of `self` for the call so the writes below can borrow `self`
    /// mutably, and put back afterwards so the next response on this connection
    /// reuses the same allocation; it is only ever read between the write that
    /// fills it and the client write that consumes it, so no reused byte can be
    /// mistaken for a new one.
    ///
    /// Response credit is granted lazily. A view starts each body with
    /// [`INITIAL_WINDOW`] bytes, and this is the only granter, so the credit a
    /// view still holds is `INITIAL_WINDOW` minus the body bytes taken off the
    /// stream and not yet granted back. The grant goes out only once that falls
    /// to [`WINDOW_LOW_WATER`], and it returns everything owed, restoring the
    /// view to a full window. Checking the mark *before* waiting for the next
    /// frame is what keeps a view that has spent its credit from deadlocking:
    /// such a view has nothing left to send, so no frame will ever arrive to
    /// trigger the grant it is blocked on.
    pub(super) async fn relay(
        &mut self,
        stream: &mut Stream,
        request: &RequestHead,
        force_close: bool,
    ) -> Result<Relay, HttpError> {
        let mut head = std::mem::take(&mut self.scratch);
        let outcome = self
            .relay_frames(stream, request, force_close, &mut head)
            .await;
        self.scratch = head;
        outcome
    }

    /// [`Conn::relay`] proper: write the response, frame by frame, into `head`
    /// as its reusable response-head buffer.
    async fn relay_frames(
        &mut self,
        stream: &mut Stream,
        request: &RequestHead,
        force_close: bool,
        head: &mut Vec<u8>,
    ) -> Result<Relay, HttpError> {
        let mut resp = Resp::new();
        // Body bytes taken off the stream, written or knowingly dropped, that
        // have not been granted back yet. The view's remaining credit is
        // `INITIAL_WINDOW` minus this.
        let mut owed: u64 = 0;
        loop {
            // Grant only when the view is running low, and always before
            // waiting: a small response never reaches the mark, so it never
            // costs a `WINDOW`, and a view that has run dry is topped back up
            // rather than left waiting for a frame it cannot send.
            if owed > 0 && u64::from(INITIAL_WINDOW).saturating_sub(owed) <= WINDOW_LOW_WATER {
                let bytes = owed.min(u64::from(u32::MAX)) as u32;
                let _ = stream.send_window(bytes);
                owed -= u64::from(bytes);
            }
            let Some(frame) = stream.recv().await? else {
                // No answer can arrive any more.
                return Ok(self.fail(&mut resp, 502).await);
            };
            match &frame {
                Frame::RespHead(head_frame) => {
                    if resp.head_written {
                        // A second head would be a second response.
                        return Ok(Relay::Abort);
                    }
                    let no_body =
                        request.is_head() || matches!(head_frame.status, 100..=199 | 204 | 304);
                    // The view may ask for the connection to be closed too,
                    // even though its own `Connection` header never reaches the
                    // client. An early answer always closes: the upload it
                    // interrupted can never be read to its end (`R13`).
                    //
                    // `prepare` drops the view's hop-by-hop fields — a
                    // `Connection` or `Keep-Alive` of its own included — as it
                    // writes the head, and writes `Connection: close` when the
                    // decision below is a close, so no stripped copy of the
                    // head is built for the early answer.
                    let may_keep_alive = !force_close
                        && request.keep_alive
                        && !crate::headers::has_token(&head_frame.headers, "connection", "close");
                    let prepared = match response::prepare(
                        head_frame,
                        no_body,
                        request.version == Version::Http11,
                        may_keep_alive,
                        head,
                    ) {
                        Ok(prepared) => prepared,
                        // Injection from the view: nothing is written yet, so
                        // the client gets an honest 502 instead.
                        Err(_) => return Ok(self.fail(&mut resp, 502).await),
                    };
                    if !self.write_client(stream, head).await {
                        return Ok(Relay::Abort);
                    }
                    resp.framing = prepared.framing;
                    resp.close = !prepared.keep_alive;
                    resp.head_written = true;
                    // The answer came: nothing needs sending again.
                    self.resend = None;
                }
                Frame::RespBody(chunk) => {
                    if !self.write_body(stream, &mut resp, chunk).await {
                        return Ok(Relay::Abort);
                    }
                    // Credit is owed for every body byte the connection has
                    // dealt with, written or knowingly dropped: the view may
                    // send that much again.
                    owed = owed.saturating_add(chunk.len() as u64);
                }
                Frame::RespEnd => {
                    if !resp.head_written {
                        return Ok(self.fail(&mut resp, 502).await);
                    }
                    match resp.framing {
                        Framing::Chunked => {
                            if !self.write_client(stream, response::LAST_CHUNK).await {
                                return Ok(Relay::Abort);
                            }
                        }
                        // The view promised more than it sent: the client is
                        // still waiting for bytes that will never come, so the
                        // only honest thing left is to close.
                        Framing::Length(len) if resp.written < len => return Ok(Relay::Abort),
                        _ => {}
                    }
                    return Ok(if resp.close {
                        Relay::Close
                    } else {
                        Relay::KeepAlive
                    });
                }
                // The view could not build the response: 502 if the client has
                // not seen anything yet, otherwise close abruptly — for a
                // chunked body, without ever writing the terminating chunk.
                Frame::RespAbort { .. } => return Ok(self.fail(&mut resp, 502).await),
                // The scheduler never dispatched the request and a reload is replacing
                // it. A kept request is sent again and waited for no longer than the
                // scheduler's queue wait left it; anything else, or a replacement that
                // cannot take it, is answered `503` now, as the scheduler would have.
                Frame::Retry { wait_ms } => {
                    let retry_after = wait_ms.div_ceil(1000).max(1);
                    let kept = if resp.head_written {
                        None
                    } else {
                        self.resend.take().filter(|_| *wait_ms > 0)
                    };
                    let Some(kept) = kept else {
                        return Ok(self.unavailable(stream, &resp, retry_after).await);
                    };
                    // The wait bounds only the re-send, which can wait on the writer.
                    // Once the request is on the replacement's channel, its own queue
                    // and request timeouts apply, and a dispatched request is never
                    // cancelled at this wait (#545).
                    let until = Instant::now() + Duration::from_millis(u64::from(*wait_ms));
                    match timeout_at(until, stream.resend(kept.frames)).await {
                        Ok(true) => {}
                        Ok(false) => {
                            return Ok(self.unavailable(stream, &resp, retry_after).await);
                        }
                        Err(_) => {
                            let _ = stream.send_cancel().await;
                            return Ok(self.unavailable(stream, &resp, retry_after).await);
                        }
                    }
                }
                _ => {}
            }
            // The frame is off the connection's hands, so a client that is
            // keeping up never counts against its own buffer.
            stream.release(&frame);
        }
    }

    /// Answers `503` with `Retry-After` for a request the scheduler handed back that
    /// no replacement took. Once a response has started a second head cannot be
    /// written: the request is cancelled and the connection abandoned, as [`Self::fail`]
    /// does.
    async fn unavailable(&mut self, stream: &Stream, resp: &Resp, retry_after: u32) -> Relay {
        if resp.head_written {
            let _ = stream.send_cancel().await;
            return Relay::Abort;
        }
        match self
            .io
            .write_all(&response::simple_retry(503, retry_after))
            .await
        {
            Ok(()) => Relay::Close,
            Err(_) => Relay::Abort,
        }
    }

    /// Write a response the front end produced itself, or close the connection
    /// when the client has already seen part of one.
    async fn fail(&mut self, resp: &mut Resp, status: u16) -> Relay {
        if resp.head_written {
            return Relay::Abort;
        }
        resp.head_written = true;
        match self.io.write_all(&response::simple(status)).await {
            Ok(()) => Relay::Close,
            Err(_) => Relay::Abort,
        }
    }

    /// Write one body chunk, honouring the framing already announced.
    ///
    /// Returns whether the client still has the bytes; `false` means the write
    /// failed or the stream was failed underneath it.
    async fn write_body(&mut self, stream: &Stream, resp: &mut Resp, chunk: &[u8]) -> bool {
        if !resp.head_written {
            // A body before the head is a view bug; ignore it and wait for the
            // head or an abort.
            return true;
        }
        match resp.framing {
            Framing::None => true,
            Framing::Length(len) => {
                let left = len.saturating_sub(resp.written);
                if left == 0 {
                    // Longer than advertised: truncate and close.
                    resp.close = true;
                    return true;
                }
                let take = left.min(chunk.len() as u64) as usize;
                if take < chunk.len() {
                    resp.close = true;
                }
                if !self.write_client(stream, &chunk[..take]).await {
                    return false;
                }
                resp.written += take as u64;
                true
            }
            Framing::Chunked => {
                // An empty chunk would terminate the body.
                if chunk.is_empty() {
                    return true;
                }
                let framed = response::chunk(chunk);
                if !self.write_client(stream, &framed).await {
                    return false;
                }
                resp.written += chunk.len() as u64;
                true
            }
            Framing::Close => {
                if !self.write_client(stream, chunk).await {
                    return false;
                }
                resp.written += chunk.len() as u64;
                true
            }
        }
    }
}
