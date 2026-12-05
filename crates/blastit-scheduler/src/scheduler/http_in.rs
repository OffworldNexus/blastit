//! The scheduler's read side of `http.chan`, taken on the scheduling loop.
//!
//! A reload stops this scheduler and the replacement image adopts the same
//! socket (§4.6). A frame this side has taken off that socket and not handled
//! is lost with the scheduler, so the bytes are read here only when the loop
//! asks for them: a read is cancel-safe, a decoded frame waits in the ready
//! queue until it is handled, and the scheduler stops only at a frame boundary.
//! Every byte this side has not read stays in the kernel for the next image
//! (bug #323).

use std::collections::VecDeque;

use blastit_frame::{Decoder, Limits};
use tokio::io::{AsyncReadExt, ReadHalf};
use tokio::net::UnixStream;

use super::HttpIn;

/// The most bytes taken off `http.chan` by one read.
const READ_CHUNK: usize = 64 * 1024;

/// The read half of `http.chan`, read by the scheduling loop itself.
pub(super) struct HttpReader {
    read: ReadHalf<UnixStream>,
    decoder: Decoder,
    buf: Vec<u8>,
    /// Frames already taken off the socket, waiting to be handled. Holds at most
    /// one read's frames: a read takes at most `READ_CHUNK` (64 KiB) off the
    /// socket, and nothing is read again until this queue is empty. That bound
    /// replaces the old 64-frame channel cap as the backpressure limit.
    ready: VecDeque<HttpIn>,
    /// The end of the channel, or a broken frame, has been reported: nothing
    /// more is read.
    ended: bool,
}

impl HttpReader {
    pub(super) fn new(read: ReadHalf<UnixStream>, limits: Limits) -> Self {
        Self {
            read,
            decoder: Decoder::with_capacity(limits, 8 * 1024),
            buf: vec![0u8; READ_CHUNK],
            ready: VecDeque::new(),
            ended: false,
        }
    }

    /// The next frame, or the end of the channel.
    ///
    /// Cancel-safe: a `select!` that drops this future before the read completes
    /// has taken nothing off the socket. Once a read completes, every whole frame
    /// it holds is queued before this returns, so nothing read is ever dropped.
    pub(super) async fn next(&mut self) -> HttpIn {
        loop {
            if let Some(event) = self.ready.pop_front() {
                return event;
            }
            if self.ended {
                return std::future::pending().await;
            }
            match self.read.read(&mut self.buf).await {
                Ok(0) | Err(_) => {
                    self.ready.push_back(HttpIn::Closed);
                    self.ended = true;
                }
                Ok(count) => {
                    self.decoder.push(&self.buf[..count]);
                    self.queue_whole_frames();
                }
            }
        }
    }

    /// Moves every whole frame the decoder holds onto the ready queue.
    fn queue_whole_frames(&mut self) {
        loop {
            match self.decoder.next_raw() {
                Ok(Some((id, raw))) => self.ready.push_back(HttpIn::Frame { id, raw }),
                Ok(None) => return,
                Err(error) => {
                    self.ready.push_back(HttpIn::Failed(error));
                    self.ended = true;
                    return;
                }
            }
        }
    }

    /// The next frame already read off the socket, for a stop to handle.
    pub(super) fn take_ready(&mut self) -> Option<HttpIn> {
        self.ready.pop_front()
    }

    /// Whether the scheduler may stop now: the channel has ended, or no byte is
    /// left half-way through a frame. Stopping mid-frame would leave the next
    /// image reading the middle of a frame.
    ///
    /// A partial frame has no deadline of its own: `http` writes whole frames,
    /// and `next` keeps reading, so the wait ends when the rest arrives. A
    /// stalled `http` is bounded by the cycle's `CYCLE_GRACE`, which SIGKILLs
    /// the scheduler once it expires.
    pub(super) fn at_rest(&self) -> bool {
        self.ended || self.decoder.buffered() == 0
    }
}
