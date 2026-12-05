//! Reads from and writes to the client socket, each bounded by its deadline.

use std::io;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::{Instant, timeout_at};

use super::Conn;
use crate::chan::Stream;

/// Most bytes read from the client in one go.
const READ_CHUNK: usize = 16 * 1024;

/// How long a refused client may keep sending after its refusal is written.
const LINGER: std::time::Duration = std::time::Duration::from_millis(500);

/// Consumed bytes below this mark are not worth moving to the front of the
/// buffer; above it, the buffer is compacted once the read cursor is past
/// halfway.
const COMPACT_THRESHOLD: usize = 4096;

/// The result of waiting for more of a request body.
pub(super) enum BodyFill {
    /// At least one byte arrived.
    Bytes,
    /// The client went quiet for `keepalive_timeout`.
    Idle,
    /// `body_timeout` ran out for the request as a whole.
    Expired,
    /// The client is gone, or the read failed.
    Closed,
    /// The scheduler answered while the upload was still in progress.
    Responded,
    /// The scheduler channel failed while the body was still arriving.
    ChannelClosed,
}

/// The result of waiting for more of a request head.
pub(super) enum Filled {
    /// At least one byte arrived.
    Bytes,
    /// Nothing arrived before the deadline.
    Idle,
    /// The client is gone, or the read failed.
    Closed,
}

impl<IO> Conn<'_, IO>
where
    IO: AsyncRead + AsyncWrite + Unpin,
{
    /// Read more bytes, giving up at `deadline`, and stop early once
    /// `http.chan` is gone: there is no point taking a request nobody can
    /// route.
    pub(super) async fn fill_head(&mut self, deadline: Instant) -> Filled {
        let chan = self.chan;
        tokio::select! {
            filled = self.fill_until(deadline) => filled,
            () = chan.closed() => Filled::Closed,
        }
    }

    /// Read more bytes, giving up at `deadline`.
    async fn fill_until(&mut self, deadline: Instant) -> Filled {
        match timeout_at(deadline, self.fill()).await {
            Err(_) => Filled::Idle,
            Ok(Ok(0)) | Ok(Err(_)) => Filled::Closed,
            Ok(Ok(_)) => Filled::Bytes,
        }
    }

    /// Read more bytes, giving up after `keepalive_timeout` with nothing
    /// arriving.
    ///
    /// Two bounds apply to a body: no byte for `keepalive_timeout` means the
    /// client is gone, and `body_timeout` caps the upload as a whole no matter
    /// how steadily it trickles in. Whichever comes first wins — and a channel
    /// that has failed cuts the wait short, because nobody would read the body
    /// anyway.
    pub(super) async fn fill_body(&mut self, stream: &mut Stream, deadline: Instant) -> BodyFill {
        let idle_deadline = Instant::now() + self.cfg.keepalive_timeout;
        let (filled, expired) = if idle_deadline < deadline {
            (self.fill_until(idle_deadline), false)
        } else {
            (self.fill_until(deadline), true)
        };
        tokio::select! {
            filled = filled => match (filled, expired) {
                (Filled::Bytes, _) => BodyFill::Bytes,
                (Filled::Closed, _) => BodyFill::Closed,
                (Filled::Idle, false) => BodyFill::Idle,
                (Filled::Idle, true) => BodyFill::Expired,
            },
            // A response that arrives mid-upload (an early `413`, `400`, …) ends
            // the read: the frame is kept for `relay` (`R13`).
            responded = stream.wait_response() => {
                if responded {
                    BodyFill::Responded
                } else {
                    BodyFill::ChannelClosed
                }
            },
        }
    }

    /// Read more of a request body that has no stream yet, the way
    /// [`Conn::fill_body`] does, minus the response race: nothing can be
    /// answered mid-upload while nothing has been forwarded. `deadline` is the
    /// whole body's (`body_timeout`), so a sender that keeps each read under
    /// `keepalive_timeout` is still cut off when it runs out.
    pub(super) async fn fill_upload(&mut self, deadline: Instant) -> BodyFill {
        let idle_deadline = Instant::now() + self.cfg.keepalive_timeout;
        let chan = self.chan;
        let (filled, expired) = if idle_deadline < deadline {
            (self.fill_until(idle_deadline), false)
        } else {
            (self.fill_until(deadline), true)
        };
        tokio::select! {
            filled = filled => match (filled, expired) {
                (Filled::Bytes, _) => BodyFill::Bytes,
                (Filled::Closed, _) => BodyFill::Closed,
                (Filled::Idle, false) => BodyFill::Idle,
                (Filled::Idle, true) => BodyFill::Expired,
            },
            () = chan.closed() => BodyFill::ChannelClosed,
        }
    }

    /// One read into the buffer, compacting it first when that pays off.
    async fn fill(&mut self) -> io::Result<usize> {
        if self.pos == self.buf.len() {
            self.buf.clear();
            self.pos = 0;
        } else if self.pos >= COMPACT_THRESHOLD && self.pos * 2 >= self.buf.len() {
            self.buf.copy_within(self.pos.., 0);
            self.buf.truncate(self.buf.len() - self.pos);
            self.pos = 0;
        }
        let mut chunk = [0u8; READ_CHUNK];
        let read = self.io.read(&mut chunk).await?;
        self.buf.extend_from_slice(&chunk[..read]);
        Ok(read)
    }

    /// Half-close the client socket, then read and discard what the client is
    /// still sending, for at most [`LINGER`].
    ///
    /// A refusal sent while the client is mid-upload must not close the socket
    /// with unread data in it: the kernel answers that with a reset, and a reset
    /// can throw away the refusal before the client has read it.
    pub(super) async fn linger(&mut self) {
        let _ = self.io.shutdown().await;
        let deadline = Instant::now() + LINGER;
        let mut sink = [0u8; READ_CHUNK];
        while let Ok(Ok(read)) = timeout_at(deadline, self.io.read(&mut sink)).await {
            if read == 0 {
                break;
            }
        }
    }

    /// Write bytes to the client, giving up as soon as the stream fails.
    ///
    /// The channel reader fails a stream whose client has stopped reading, so
    /// this returns `false` rather than waiting for a client that may never
    /// read again. `true` means the bytes are on their way.
    pub(super) async fn write_client(&mut self, stream: &Stream, bytes: &[u8]) -> bool {
        tokio::select! {
            result = self.io.write_all(bytes) => result.is_ok(),
            () = stream.aborted() => false,
        }
    }
}
