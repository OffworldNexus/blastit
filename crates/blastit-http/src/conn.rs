//! One client connection: parsing, limits, forwarding and encoding
//! (ARCHITECTURE.md §2.3, §3.2).
//!
//! The loop is deliberately serial. A connection carries requests one at a
//! time, in the order they arrived, which is what pipelining means; leftover
//! bytes in the read buffer are simply the start of the next request. Only the
//! response is relayed frame by frame, so a large body never has to exist in
//! one piece on either side. The one exception is a chunked request body, which
//! is read whole before its head is forwarded, because the scheduler is only
//! given an exact `Content-Length`. Those bytes are held against one budget
//! shared by every connection (see [`budget`]), and a body that does not fit in
//! it is refused with `503` and `Retry-After`.

mod budget;
mod chunked_body;
mod credit;
mod reject;
mod relay;
mod request;
mod upgrade;
mod wire;

pub use self::budget::BufferBudget;
pub(crate) use self::budget::Reservation;
pub(crate) use self::reject::emit_rejected;

use std::sync::Arc;

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::Instant;

use self::request::HeadOutcome;
use crate::Emit;
use crate::chan::Chan;
use crate::config::HttpConfig;
use crate::error::HttpError;

/// A request kept to send again (`request.rs`): its frames, and the share of the
/// buffer budget that holds their bytes. The share goes back when the copy is
/// dropped, which is when the response head arrives or the request ends.
pub(super) struct Resend {
    pub(super) frames: Vec<blastit_frame::Frame>,
    _charge: Reservation,
}

/// One client connection.
pub(crate) struct Conn<'a, IO> {
    io: IO,
    peer: String,
    cfg: &'a HttpConfig,
    emit: &'a Emit,
    chan: &'a Chan,
    /// The buffer budget every connection of this front end draws on.
    budget: Arc<BufferBudget>,
    buf: Vec<u8>,
    pos: usize,
    /// Per-connection scratch for the response-head writer ([`Conn::relay`]),
    /// reused across requests so that an encoded response head does not have to
    /// allocate for itself. Each use clears it first.
    scratch: Vec<u8>,
    /// The request in flight, kept to send again while it is cheap: the scheduler
    /// may hand it back unserved (a reload), and then it is re-sent (`request.rs`).
    /// Dropped when the response starts and at the end of each request.
    resend: Option<Resend>,
    started: Instant,
    requests: u64,
}

impl<'a, IO> Conn<'a, IO>
where
    IO: AsyncRead + AsyncWrite + Unpin,
{
    /// A connection over `io`, accepted at `peer`, drawing on `budget`.
    pub(crate) fn new(
        io: IO,
        peer: String,
        cfg: &'a HttpConfig,
        emit: &'a Emit,
        chan: &'a Chan,
        budget: Arc<BufferBudget>,
    ) -> Self {
        Self {
            io,
            peer,
            cfg,
            emit,
            chan,
            budget,
            buf: Vec::new(),
            pos: 0,
            scratch: Vec::new(),
            resend: None,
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
                    let keep_alive = self.serve(head).await?;
                    self.resend = None;
                    if !keep_alive {
                        return Ok(());
                    }
                }
            }
        }
    }
}
