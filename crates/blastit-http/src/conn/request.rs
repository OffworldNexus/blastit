//! Reading a request head, forwarding its body and dispatching it
//! (ARCHITECTURE.md §2.3).

use blastit_events::RejectReason;
use blastit_frame::{Frame, ReqHead};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::time::Instant;

use super::Conn;
use super::credit::{Credit, CreditWait};
use super::reject::{refuse_body, too_large};
use super::relay::Relay;
use super::wire::{BodyFill, Filled};
use crate::chan::Stream;
use crate::chunked::{ChunkError, Dechunker, Step};
use crate::error::HttpError;
use crate::head::{BodyFraming, Parsed, Reject, RequestHead};
use crate::response;

/// What ended the head-reading phase.
pub(super) enum HeadOutcome {
    /// Client gone, or an idle connection that timed out: say nothing.
    Close,
    /// Refuse the request, then close.
    Reject(Reject),
    /// A usable request.
    Request(RequestHead),
}

/// What ended the body-reading phase.
enum BodyOutcome {
    /// `REQ_END` was sent.
    Sent,
    /// The scheduler answered from the head while the body was still arriving:
    /// stop reading the client socket and relay that answer, closing after it.
    Early,
    /// The client stopped sending; `CANCEL` is due.
    ClientGone,
    /// The body was refused; the request may already have reached the
    /// scheduler, so `CANCEL` is due as well.
    Refused(Reject),
    /// The body took longer than `body_timeout`; `CANCEL` is due.
    TimedOut,
    /// The scheduler channel failed while the body was still arriving.
    ChannelClosed,
}

impl<IO> Conn<'_, IO>
where
    IO: AsyncRead + AsyncWrite + Unpin,
{
    /// Read and normalise the head of the next request.
    pub(super) async fn read_head(&mut self) -> HeadOutcome {
        let first = self.requests == 0;

        // Nothing of this request has arrived yet. The first request has to
        // arrive within `header_timeout` of the accept; a later one may sit
        // idle for `keepalive_timeout`, and is then closed silently.
        if self.pos == self.buf.len() {
            let deadline = if first {
                self.started + self.cfg.header_timeout
            } else {
                Instant::now() + self.cfg.keepalive_timeout
            };
            match self.fill_head(deadline).await {
                Filled::Bytes => {}
                Filled::Idle | Filled::Closed => return HeadOutcome::Close,
            }
        }

        // The head itself gets `header_timeout`, measured from the first byte
        // of the request — or from the accept, for the first request.
        let deadline = if first {
            self.started + self.cfg.header_timeout
        } else {
            Instant::now() + self.cfg.header_timeout
        };
        loop {
            match crate::head::parse(&self.buf[self.pos..], self.cfg, &self.peer) {
                Parsed::Complete(head, used) => {
                    if used > self.cfg.max_header_bytes {
                        return HeadOutcome::Reject(too_large());
                    }
                    self.pos += used;
                    return HeadOutcome::Request(head);
                }
                Parsed::Reject(reject) => return HeadOutcome::Reject(reject),
                Parsed::Partial => {
                    // An incomplete head that already fills the limit cannot
                    // become acceptable by growing.
                    if self.buf.len() - self.pos > self.cfg.max_header_bytes {
                        return HeadOutcome::Reject(too_large());
                    }
                }
            }
            match self.fill_head(deadline).await {
                Filled::Bytes => {}
                Filled::Idle => {
                    // Bytes did arrive, so the client is owed an answer.
                    return HeadOutcome::Reject(Reject {
                        status: 408,
                        reason: RejectReason::Other("header_timeout".into()),
                        remote_addr: None,
                    });
                }
                Filled::Closed => return HeadOutcome::Close,
            }
        }
    }

    /// Forward one request and relay its response.
    ///
    /// Returns whether the connection may carry another request.
    pub(super) async fn serve(&mut self, head: RequestHead) -> Result<bool, HttpError> {
        let Some(mut stream) = self.chan.open() else {
            // Every stream id is in flight: nothing can be forwarded until one
            // finishes, which a front end that is serving at all will do soon.
            self.refuse(
                &head.remote_addr.clone(),
                503,
                RejectReason::Other("stream_ids_exhausted".into()),
            )
            .await;
            return Ok(false);
        };
        let request = ReqHead {
            method: head.method.clone(),
            target: head.target.clone(),
            headers: head.headers.clone(),
            remote_addr: head.remote_addr.clone(),
            scheme: head.scheme,
            server_name: head.server_name.clone(),
            server_port: self.cfg.server_port,
            peer_addr: head.peer_addr.clone(),
        };
        // A head that does not fit one frame cannot be forwarded at all.
        // Measuring it here, rather than letting the writer task discover it,
        // keeps one oversized request from looking like a dead channel — and
        // measuring it with `encoded_len` rather than by encoding it into the
        // scratch buffer means the head is never copied just to be sized.
        let frame = Frame::ReqHead(request);
        if self
            .cfg
            .frame_limits
            .encoded_len(&frame, stream.id())
            .is_err()
        {
            self.refuse(&head.remote_addr.clone(), 431, RejectReason::HeaderTooLarge)
                .await;
            return Ok(false);
        }

        match stream.send_frame(frame).await {
            Ok(()) => {}
            // The scheduler is gone: answer the one request that is in hand,
            // and let the accept loop report the channel as fatal.
            Err(_) => {
                let _ = self.io.write_all(&response::simple(502)).await;
                return Ok(false);
            }
        }

        // The body has to be in by `body_timeout` after the head, whatever
        // else happens, because nothing will answer a request whose upload is
        // still trickling when the client gives up.
        let body_deadline = Instant::now() + self.cfg.body_timeout;

        // `100 Continue` goes out as soon as the head is on its way, and not
        // one step earlier: a client is allowed to wait for it before sending
        // a single body byte.
        if head.expect_continue
            && head.body.wants_body()
            && self.io.write_all(response::CONTINUE).await.is_err()
        {
            let _ = stream.send_cancel().await;
            return Ok(false);
        }

        let mut credit = Credit::new(&stream);
        match self
            .stream_body(&mut stream, &head, body_deadline, &mut credit)
            .await
        {
            BodyOutcome::Sent => {}
            // The scheduler answered from the head while the upload was still
            // arriving: stop reading the client socket, relay the answer with
            // `Connection: close`, and close the socket right after it (`R13`,
            // design §4.2 D.1).
            BodyOutcome::Early => {
                let _ = self.relay(&mut stream, &head, true).await?;
                // `relay` already forced the close; shut the write side so the
                // client sees the end of the connection immediately instead of
                // waiting for the body deadline.
                let _ = self.io.shutdown().await;
                return Ok(false);
            }
            BodyOutcome::ClientGone => {
                let _ = stream.send_cancel().await;
                return Ok(false);
            }
            BodyOutcome::Refused(reject) => {
                let _ = stream.send_cancel().await;
                self.reject(reject).await;
                return Ok(false);
            }
            // The body took too long: the request is cancelled, and since
            // nothing of a response has been written, the client gets a 408.
            BodyOutcome::TimedOut => {
                let _ = stream.send_cancel().await;
                self.refuse(
                    &head.remote_addr.clone(),
                    408,
                    RejectReason::Other("body_timeout".into()),
                )
                .await;
                return Ok(false);
            }
            // The scheduler went away while the body was still arriving.
            BodyOutcome::ChannelClosed => {
                let _ = self.io.write_all(&response::simple(502)).await;
                return Ok(false);
            }
        }

        match self.relay(&mut stream, &head, false).await? {
            Relay::KeepAlive => Ok(true),
            Relay::Close => Ok(false),
            Relay::Abort => {
                let _ = stream.send_cancel().await;
                Ok(false)
            }
        }
    }

    /// Stream the request body to the scheduler, framed as it arrived, and no
    /// faster than its credit allows.
    async fn stream_body(
        &mut self,
        stream: &mut Stream,
        head: &RequestHead,
        deadline: Instant,
        credit: &mut Credit,
    ) -> BodyOutcome {
        match head.body {
            BodyFraming::None | BodyFraming::ContentLength(0) => match stream.send_end().await {
                Ok(()) => BodyOutcome::Sent,
                Err(_) => BodyOutcome::ChannelClosed,
            },
            BodyFraming::ContentLength(len) => {
                self.stream_fixed_body(stream, len, deadline, credit).await
            }
            BodyFraming::Chunked => {
                self.stream_chunked_body(stream, head, deadline, credit)
                    .await
            }
        }
    }

    /// Stream a `Content-Length` body, one `REQ_BODY` frame per read.
    async fn stream_fixed_body(
        &mut self,
        stream: &mut Stream,
        len: u64,
        deadline: Instant,
        credit: &mut Credit,
    ) -> BodyOutcome {
        let mut remaining = len;
        while remaining > 0 {
            // The scheduler may have answered from the head alone (a `413` for
            // a body it will not take): stop reading this client's socket and
            // relay that answer instead (`R13`).
            if stream.try_peek_response() {
                return BodyOutcome::Early;
            }
            // Out of credit: stop reading this client's socket until the app
            // has consumed some of what it already has.
            if credit.available() == 0 {
                match self.wait_for_credit(stream, deadline, credit).await {
                    CreditWait::Granted => continue,
                    CreditWait::Responded => return BodyOutcome::Early,
                    CreditWait::Expired => return BodyOutcome::TimedOut,
                    CreditWait::ChannelClosed => return BodyOutcome::ChannelClosed,
                }
            }
            if self.pos == self.buf.len() {
                match self.fill_body(stream, deadline).await {
                    BodyFill::Bytes => {}
                    BodyFill::Responded => return BodyOutcome::Early,
                    BodyFill::Idle | BodyFill::Closed => return BodyOutcome::ClientGone,
                    BodyFill::Expired => return BodyOutcome::TimedOut,
                    BodyFill::ChannelClosed => return BodyOutcome::ChannelClosed,
                }
            }
            let buffered = (self.buf.len() - self.pos) as u64;
            let take = remaining.min(credit.available()).min(buffered) as usize;
            if take == 0 {
                continue;
            }
            let body = self.buf[self.pos..self.pos + take].to_vec();
            self.pos += take;
            remaining -= take as u64;
            credit.spend(take as u64);
            if stream.send_body(body).await.is_err() {
                return BodyOutcome::ChannelClosed;
            }
        }
        match stream.send_end().await {
            Ok(()) => BodyOutcome::Sent,
            Err(_) => BodyOutcome::ChannelClosed,
        }
    }

    /// De-chunk a body as it arrives and stream it on, no faster than its
    /// credit allows.
    async fn stream_chunked_body(
        &mut self,
        stream: &mut Stream,
        head: &RequestHead,
        deadline: Instant,
        credit: &mut Credit,
    ) -> BodyOutcome {
        let mut dechunker = Dechunker::new(self.cfg.max_body_bytes);
        self.scratch.clear();
        self.pending.clear();
        let mut done = false;
        loop {
            // An early answer from the scheduler ends the upload here, exactly
            // as for a fixed-length body (`R13`).
            if stream.try_peek_response() {
                return BodyOutcome::Early;
            }
            // 1. Hand over what is decoded and already paid for.
            if credit.available() > 0 && !self.pending.is_empty() {
                let take = (self.pending.len() as u64).min(credit.available()) as usize;
                let body: Vec<u8> = self.pending.drain(..take).collect();
                credit.spend(take as u64);
                if stream.send_body(body).await.is_err() {
                    return BodyOutcome::ChannelClosed;
                }
                continue;
            }
            // 2. The body is over and everything decoded has been sent.
            if done && self.pending.is_empty() {
                return match stream.send_end().await {
                    Ok(()) => BodyOutcome::Sent,
                    Err(_) => BodyOutcome::ChannelClosed,
                };
            }
            // 3. Out of credit: stop reading this client's socket until the app
            //    has consumed some of what it already has.
            if credit.available() == 0 {
                match self.wait_for_credit(stream, deadline, credit).await {
                    CreditWait::Granted => continue,
                    CreditWait::Responded => return BodyOutcome::Early,
                    CreditWait::Expired => return BodyOutcome::TimedOut,
                    CreditWait::ChannelClosed => return BodyOutcome::ChannelClosed,
                }
            }
            // 4. Decode more, reading from the client only when there is
            //    nothing buffered to work on.
            let pushed = dechunker.push(&self.buf[self.pos..], &mut self.scratch);
            let (used, step) = match pushed {
                Ok((0, _)) => {
                    // Not even half a chunk line: read more and try again.
                    match self.fill_body(stream, deadline).await {
                        BodyFill::Bytes => continue,
                        BodyFill::Responded => return BodyOutcome::Early,
                        BodyFill::Idle | BodyFill::Closed => return BodyOutcome::ClientGone,
                        BodyFill::Expired => return BodyOutcome::TimedOut,
                        BodyFill::ChannelClosed => return BodyOutcome::ChannelClosed,
                    }
                }
                Ok(progress) => progress,
                Err(ChunkError::TooLarge) => {
                    return BodyOutcome::Refused(refuse_body(
                        head,
                        413,
                        RejectReason::BodyTooLarge,
                    ));
                }
                Err(ChunkError::Malformed) => {
                    return BodyOutcome::Refused(refuse_body(
                        head,
                        400,
                        RejectReason::MalformedRequest,
                    ));
                }
            };
            self.pos += used;
            self.pending.append(&mut self.scratch);
            done = step == Step::Done;
        }
    }
}
