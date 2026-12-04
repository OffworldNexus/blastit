//! One client connection: parsing, limits, forwarding and encoding
//! (ARCHITECTURE.md §2.3, §3.2).
//!
//! The loop is deliberately serial. A connection carries requests one at a
//! time, in the order they arrived, which is what pipelining means; leftover
//! bytes in the read buffer are simply the start of the next request. Only the
//! response is relayed frame by frame, so a large body never has to exist in
//! one piece on either side.

mod credit;
mod reject;
mod relay;
mod request;
mod wire;

pub(crate) use self::reject::emit_rejected;

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::Instant;

use self::request::HeadOutcome;
use crate::Emit;
use crate::chan::Chan;
use crate::config::HttpConfig;
use crate::error::HttpError;

/// One client connection.
pub(crate) struct Conn<'a, IO> {
    io: IO,
    peer: String,
    cfg: &'a HttpConfig,
    emit: &'a Emit,
    chan: &'a Chan,
    buf: Vec<u8>,
    pos: usize,
    /// Per-connection scratch, reused across requests so that neither a
    /// decoded request body nor an encoded response head has to allocate for
    /// itself. It belongs to the connection and outlives any single request;
    /// each user clears it before writing and is done with it before the next
    /// user touches it. The chunked-body decoder ([`Conn::stream_chunked_body`])
    /// and the response-head writer ([`Conn::relay`]) never run at the same
    /// time — a body is fully streamed before its response is relayed — so one
    /// buffer serves both.
    scratch: Vec<u8>,
    /// De-chunked body bytes that are decoded but not yet sent, because the
    /// stream has no credit left for them.
    pending: Vec<u8>,
    started: Instant,
    requests: u64,
}

impl<'a, IO> Conn<'a, IO>
where
    IO: AsyncRead + AsyncWrite + Unpin,
{
    /// A connection over `io`, accepted at `peer`.
    pub(crate) fn new(
        io: IO,
        peer: String,
        cfg: &'a HttpConfig,
        emit: &'a Emit,
        chan: &'a Chan,
    ) -> Self {
        Self {
            io,
            peer,
            cfg,
            emit,
            chan,
            buf: Vec::new(),
            pos: 0,
            scratch: Vec::new(),
            pending: Vec::new(),
            started: Instant::now(),
            requests: 0,
        }
    }

    /// Serve requests on this connection until it ends.
    ///
    /// Only a broken scheduler channel is an error; every client-side failure
    /// simply ends the connection.
    pub(crate) async fn run(mut self) -> Result<(), HttpError> {
        loop {
            match self.read_head().await {
                HeadOutcome::Close => return Ok(()),
                HeadOutcome::Reject(reject) => {
                    self.reject(reject).await;
                    return Ok(());
                }
                HeadOutcome::Request(head) => {
                    self.requests += 1;
                    if !self.serve(head).await? {
                        return Ok(());
                    }
                }
            }
        }
    }
}
