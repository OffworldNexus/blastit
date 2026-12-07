//! Reading a request head, forwarding its body and dispatching it
//! (ARCHITECTURE.md §2.3).

use blastit_events::RejectReason;
use blastit_frame::{Frame, INITIAL_WINDOW, ReqHead};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::time::Instant;

use super::chunked_body::Buffered;
use super::credit::{Credit, CreditWait};
use super::reject::too_large;
use super::relay::Relay;
use super::wire::{BodyFill, Filled};
use super::{Conn, Resend};
use crate::chan::Stream;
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
pub(super) enum BodyOutcome {
    /// `REQ_END` was sent.
    Sent,
    /// The scheduler answered from the head while the body was still arriving:
    /// stop reading the client socket and relay that answer, closing after it.
    Early,
    /// The client stopped sending; `CANCEL` is due.
    ClientGone,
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
                        headers: &[],
                    });
                }
                Filled::Closed => return HeadOutcome::Close,
            }
        }
    }

    /// Forward one request and relay its response.
    ///
    /// Returns whether the connection may carry another request.
    ///
    /// A chunked body is read whole first, and the stream opens only once it is
    /// complete: the scheduler then gets an exact `Content-Length` and never a
    /// stream it has to cancel for a client that went away mid-upload.
    pub(super) async fn serve(&mut self, mut head: RequestHead) -> Result<bool, HttpError> {
        if let Some(handshake) = head.websocket.take() {
            return self.serve_upgrade(head, handshake).await;
        }
        // The body's deadline is `body_timeout` from the end of the head, and it
        // bounds the whole body: buffering, and the credit waits after it.
        let body_deadline = Instant::now() + self.cfg.body_timeout;
        let mut buffered = match head.body {
            BodyFraming::Chunked => match self.buffer_chunked(&head, body_deadline).await {
                Ok(buffered) => Some(buffered),
                Err(end) => {
                    self.answer_buffer_end(end, &head).await;
                    return Ok(false);
                }
            },
            BodyFraming::None | BodyFraming::ContentLength(_) => None,
        };
        let length = match (&buffered, head.body) {
            (Some(body), _) => Some(body.length()),
            (None, BodyFraming::ContentLength(len)) => Some(len),
            (None, _) => None,
        };
        let Some(mut stream) = self.chan.open() else {
            // Every stream id is in flight: nothing can be forwarded until one
            // finishes, which a front end that is serving at all will do soon.
            self.refuse(
                &head.remote_addr,
                503,
                RejectReason::Other("stream_ids_exhausted".into()),
            )
            .await;
            return Ok(false);
        };
        let request = ReqHead {
            method: head.method.clone(),
            target: head.target.clone(),
            headers: with_length(head.headers.clone(), length),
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
            self.refuse(&head.remote_addr, 431, RejectReason::HeaderTooLarge)
                .await;
            return Ok(false);
        }

        // Kept before the head is sent, while `frame` is still whole: a reload may
        // hand this request back (`Frame::Retry`), and then it is sent again.
        self.resend = self.resend_copy(&frame, buffered.as_ref(), head.body);
        match stream.send_frame(frame).await {
            Ok(()) => {}
            // The scheduler is gone: answer the one request that is in hand,
            // and let the accept loop report the channel as fatal.
            Err(_) => {
                let _ = self.io.write_all(&response::simple(502)).await;
                return Ok(false);
            }
        }

        // `100 Continue` goes out as soon as the head is on its way, and not
        // one step earlier: a client is allowed to wait for it before sending
        // a single body byte. A chunked body was answered before it was read.
        if buffered.is_none()
            && head.expect_continue
            && head.body.wants_body()
            && self.io.write_all(response::CONTINUE).await.is_err()
        {
            let _ = stream.send_cancel().await;
            return Ok(false);
        }

        let mut credit = Credit::new(&stream);
        let outcome = match (&mut buffered, head.body) {
            (Some(body), _) => {
                self.forward_buffered(&mut stream, body, body_deadline, &mut credit)
                    .await
            }
            (None, BodyFraming::ContentLength(len)) if len > 0 => {
                self.stream_fixed_body(&mut stream, len, body_deadline, &mut credit)
                    .await
            }
            // No body, or a declared length of zero: `REQ_END` alone proves it.
            (None, _) => match stream.send_end().await {
                Ok(()) => BodyOutcome::Sent,
                Err(_) => BodyOutcome::ChannelClosed,
            },
        };
        // Whatever of a buffered body is still held goes back to the budget now,
        // before any response is relayed: a slow download must not pin the shared
        // budget for as long as the client takes to read it.
        drop(buffered);
        match outcome {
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
            // The body took too long: the request is cancelled, and since
            // nothing of a response has been written, the client gets a 408.
            BodyOutcome::TimedOut => {
                let _ = stream.send_cancel().await;
                self.refuse(
                    &head.remote_addr,
                    408,
                    RejectReason::Other("body_timeout".into()),
                )
                .await;
                // The client may still be mid-upload: linger so the 408 is not
                // lost to a reset.
                self.linger().await;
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
}

/// The most body a request keeps for a re-send: 64 KiB. A copy held per request in
/// flight is bounded by this, and a larger body is answered `503` instead.
const RESEND_BODY_BYTES: u64 = 64 * 1024;
/// A kept copy is sent in one go, inside the stream's initial request-body credit.
const _: () = assert!(RESEND_BODY_BYTES <= INITIAL_WINDOW as u64);

impl<IO> Conn<'_, IO> {
    /// The request as frames, kept for a re-send, when it is cheap to keep: its head,
    /// its whole body (a buffered chunked body within [`RESEND_BODY_BYTES`], or none),
    /// and its end. A streamed body is never kept: its bytes already went to the
    /// scheduler, so `None`, and the connection answers `503` if the request is
    /// handed back.
    ///
    /// The copy is charged to the shared buffer budget, as a buffered body is, so
    /// the copies of every connection add up to no more than the budget. It is
    /// held until the response head arrives (`relay.rs`). A budget that cannot hold
    /// the copy keeps nothing, and the request is answered `503` if it is handed back.
    fn resend_copy(
        &self,
        head: &Frame,
        buffered: Option<&Buffered>,
        body: BodyFraming,
    ) -> Option<Resend> {
        let mut frames = vec![head.clone()];
        let mut charge = self.budget.reservation();
        match (buffered, body) {
            (Some(held), _) => {
                let length = held.length();
                if length > RESEND_BODY_BYTES || !charge.grow(length as usize) {
                    return None;
                }
                frames.extend(held.frames());
            }
            (None, BodyFraming::None | BodyFraming::ContentLength(0)) => {}
            (None, _) => return None,
        }
        frames.push(Frame::ReqEnd);
        Some(Resend {
            frames,
            _charge: charge,
        })
    }
}

/// The headers the scheduler is forwarded, with exactly one `Content-Length`
/// when the body has a length and none when it does not.
///
/// The length comes from the framing, never from the client's header alone: a
/// `Content-Length` named in a `Connection` header was stripped as hop-by-hop,
/// so the framing puts it back. The first `Content-Length` keeps its place and
/// spelling; any others are dropped, so a duplicate cannot be forwarded.
fn with_length(headers: Vec<(Vec<u8>, Vec<u8>)>, length: Option<u64>) -> Vec<(Vec<u8>, Vec<u8>)> {
    let Some(length) = length else {
        return headers
            .into_iter()
            .filter(|(name, _)| !name.eq_ignore_ascii_case(b"content-length"))
            .collect();
    };
    let value = length.to_string().into_bytes();
    let mut out = Vec::with_capacity(headers.len() + 1);
    let mut placed = false;
    for (name, held) in headers {
        if name.eq_ignore_ascii_case(b"content-length") {
            if !placed {
                out.push((name, value.clone()));
                placed = true;
            }
            continue;
        }
        out.push((name, held));
    }
    if !placed {
        out.push((b"Content-Length".to_vec(), value));
    }
    out
}
