//! A chunked request body, read whole before anything reaches the scheduler
//! (ARCHITECTURE.md §2.3).
//!
//! The scheduler is only ever given a request with an exact length. A
//! `Transfer-Encoding: chunked` body is therefore de-chunked before its stream
//! opens: the decoded bytes are held here, against the shared [`BufferBudget`],
//! and forwarded afterwards like a `Content-Length` body. Until the body is
//! complete (or refused) no stream id is taken and nothing reaches the scheduler,
//! so a refusal or a dropped client costs the scheduler nothing. Each piece is
//! given back to the budget as its frame is sent, and whatever is left is given
//! back when the [`Buffered`] body is dropped, however the request ended.

use std::collections::VecDeque;

use blastit_events::RejectReason;
use blastit_frame::Frame;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::time::Instant;

use super::Conn;
use super::budget::Reservation;
use super::credit::{Credit, CreditWait};
use super::reject::refuse_body;
use super::request::BodyOutcome;
use super::wire::BodyFill;
use crate::chan::Stream;
use crate::chunked::{ChunkError, Dechunker, Step};
use crate::head::{Reject, RequestHead};
use crate::response;

/// Most body bytes in one `REQ_BODY` frame: well under one frame's limit, and
/// never more than one window's credit at a time.
const FRAME_BODY: usize = 64 * 1024;

/// The `Retry-After`, in seconds, of a `503` for the buffer budget.
const BUSY_RETRY_AFTER: u32 = 5;

/// Why a chunked body did not reach the scheduler.
pub(super) enum BufferEnd {
    /// The client went away, or went quiet for `keepalive_timeout`: nothing is
    /// said to it.
    ClientGone,
    /// `body_timeout` ran out before the body was complete.
    TimedOut,
    /// The body was refused; the client is answered with this.
    Refused(Reject),
    /// The shared buffer budget cannot hold the body: the client is asked to
    /// come back later.
    Busy,
    /// The scheduler channel failed.
    ChannelClosed,
}

/// A chunked body read whole: its decoded pieces in order, and the budget share
/// that holds them.
pub(super) struct Buffered {
    /// The decoded bytes, one non-empty piece per decoder step.
    pieces: VecDeque<Vec<u8>>,
    /// The body's decoded length: the `Content-Length` it is forwarded with.
    length: u64,
    /// This request's share of the budget, given back piece by piece as the
    /// body is forwarded, and in full when this value is dropped.
    reservation: Reservation,
}

impl Buffered {
    /// The decoded length of the body.
    pub(super) fn length(&self) -> u64 {
        self.length
    }

    /// The whole body as the `REQ_BODY` frames it is sent in, in order.
    ///
    /// Used to keep a copy of a small body for a re-send (see `request.rs`), so
    /// it is cut exactly as [`Conn::forward_buffered`] cuts it.
    pub(super) fn frames(&self) -> Vec<Frame> {
        self.pieces
            .iter()
            .flat_map(|piece| piece.chunks(FRAME_BODY))
            .map(|chunk| Frame::ReqBody(chunk.to_vec()))
            .collect()
    }
}

impl<IO> Conn<'_, IO>
where
    IO: AsyncRead + AsyncWrite + Unpin,
{
    /// Reads and de-chunks the whole body that follows `head`.
    ///
    /// `deadline` is `body_timeout` counted from the end of the head, and it is
    /// the only bound on the body as a whole: each read waits at most
    /// `keepalive_timeout`, but the wait never runs past `deadline`, so a sender
    /// that trickles one chunk at a time cannot reset the clock. A client that
    /// asked for `100 Continue` is answered first, because it may wait for that
    /// before it sends a single byte of body.
    ///
    /// Each decoded piece is reserved from the budget before it is kept; a piece
    /// the budget cannot hold ends the body with [`BufferEnd::Busy`].
    pub(super) async fn buffer_chunked(
        &mut self,
        head: &RequestHead,
        deadline: Instant,
    ) -> Result<Buffered, BufferEnd> {
        if head.expect_continue && self.io.write_all(response::CONTINUE).await.is_err() {
            return Err(BufferEnd::ClientGone);
        }
        let mut dechunker = Dechunker::new(self.cfg.max_body_bytes);
        let mut reservation = self.budget.reservation();
        let mut pieces = VecDeque::new();
        let mut length = 0u64;
        loop {
            let mut piece = Vec::new();
            let step = match dechunker.push(&self.buf[self.pos..], &mut piece) {
                Err(ChunkError::TooLarge) => {
                    return Err(BufferEnd::Refused(refuse_body(
                        head,
                        413,
                        RejectReason::BodyTooLarge,
                    )));
                }
                Err(ChunkError::Malformed) => {
                    return Err(BufferEnd::Refused(refuse_body(
                        head,
                        400,
                        RejectReason::MalformedRequest,
                    )));
                }
                Ok((used, step)) => {
                    self.pos += used;
                    step
                }
            };
            if !piece.is_empty() {
                // Held as its own allocation, so what the budget counts is what
                // is held: the decoder's growth slack is given back first.
                piece.shrink_to_fit();
                if !reservation.grow(piece.len()) {
                    // A body that is larger than the whole budget can never be
                    // held, however long the client waits: that is a refusal of
                    // the body, not a retryable shortage of room.
                    let never_fits = length + piece.len() as u64 > self.budget.capacity() as u64;
                    return Err(if never_fits {
                        BufferEnd::Refused(refuse_body(head, 413, RejectReason::BodyTooLarge))
                    } else {
                        BufferEnd::Busy
                    });
                }
                length += piece.len() as u64;
                pieces.push_back(piece);
            }
            if step == Step::Done {
                return Ok(Buffered {
                    pieces,
                    length,
                    reservation,
                });
            }
            match self.fill_upload(deadline).await {
                BodyFill::Bytes => {}
                BodyFill::Idle | BodyFill::Closed => return Err(BufferEnd::ClientGone),
                BodyFill::Expired => return Err(BufferEnd::TimedOut),
                BodyFill::Responded | BodyFill::ChannelClosed => {
                    return Err(BufferEnd::ChannelClosed);
                }
            }
        }
    }

    /// Answers a request whose body ended before it was forwarded. Nothing has
    /// reached the scheduler, so only the client is told.
    pub(super) async fn answer_buffer_end(&mut self, end: BufferEnd, head: &RequestHead) {
        match end {
            BufferEnd::ClientGone => {}
            BufferEnd::TimedOut => {
                self.refuse(
                    &head.remote_addr,
                    408,
                    RejectReason::Other("body_timeout".into()),
                )
                .await;
                self.linger().await;
            }
            // The client may still be mid-upload: linger so the refusal is not
            // lost to a reset, as the budget refusal below does.
            BufferEnd::Refused(reject) => {
                self.reject(reject).await;
                self.linger().await;
            }
            BufferEnd::Busy => {
                self.refuse_retry(
                    &head.remote_addr,
                    503,
                    RejectReason::Other("buffer_budget".into()),
                    BUSY_RETRY_AFTER,
                )
                .await;
                self.linger().await;
            }
            BufferEnd::ChannelClosed => {
                let _ = self.io.write_all(&response::simple(502)).await;
            }
        }
    }

    /// Sends a buffered body as `REQ_BODY` frames, each within the stream's
    /// credit, then `REQ_END`. It is paced exactly as a fixed-length body is:
    /// no faster than the scheduler grants, and cut short if it answers first.
    ///
    /// Each frame's bytes are given back to the budget as they are sent.
    pub(super) async fn forward_buffered(
        &mut self,
        stream: &mut Stream,
        buffered: &mut Buffered,
        deadline: Instant,
        credit: &mut Credit,
    ) -> BodyOutcome {
        loop {
            if stream.try_peek_response() {
                return BodyOutcome::Early;
            }
            if buffered.pieces.is_empty() {
                return match stream.send_end().await {
                    Ok(()) => BodyOutcome::Sent,
                    Err(_) => BodyOutcome::ChannelClosed,
                };
            }
            if credit.available() == 0 {
                match self.wait_for_credit(stream, deadline, credit).await {
                    CreditWait::Granted => continue,
                    CreditWait::Responded => return BodyOutcome::Early,
                    CreditWait::Expired => return BodyOutcome::TimedOut,
                    CreditWait::ChannelClosed => return BodyOutcome::ChannelClosed,
                }
            }
            let Some(front) = buffered.pieces.front_mut() else {
                continue;
            };
            let take = front.len().min(FRAME_BODY).min(credit.available() as usize);
            let bytes: Vec<u8> = front.drain(..take).collect();
            if front.is_empty() {
                buffered.pieces.pop_front();
            }
            if stream.send_body(bytes).await.is_err() {
                return BodyOutcome::ChannelClosed;
            }
            credit.spend(take as u64);
            buffered.reservation.release(take);
        }
    }
}
