//! Accepting connections and running them (ARCHITECTURE.md §2.3).
//!
//! [`Server`] owns the `http.chan` client that every connection shares and the
//! configuration they read. [`serve`] is the shape init needs: the inherited
//! listener plus the inherited channel. [`serve_with`] is the same loop with the
//! channel left generic, which is what the tests use.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use blastit_events::RejectReason;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;

use crate::Emit;
use crate::chan::Chan;
use crate::config::{BUFFERED_BODY_BUDGET_BYTES, HttpConfig};
use crate::conn::{BufferBudget, Conn, emit_rejected};
use crate::error::HttpError;
use crate::response;

/// How long a shutdown waits for connections still being answered once
/// `http.chan` is gone (ARCHITECTURE.md §8).
///
/// The scheduler writes every response it owes before it leaves, so what is
/// left to do is write bytes that are already queued. A client that has stopped
/// reading is cut off here instead of holding the shutdown open.
pub const FLUSH_GRACE: Duration = Duration::from_millis(1500);

/// The listening socket init inherited (`0.0.0.0:$PORT`, §2.1).
///
/// A concrete type rather than an `Acceptor` trait: [`serve_with`] is its one
/// caller and this its one listener, so a test that needs a different stream
/// opens a real loopback socket instead of a pre-queued fake.
pub struct TcpAcceptor {
    listener: TcpListener,
}

impl TcpAcceptor {
    /// Wrap an already-bound, already-listening socket.
    pub fn new(listener: TcpListener) -> Self {
        Self { listener }
    }
}

impl TcpAcceptor {
    /// Wait for the next client connection and its address.
    ///
    /// The address is the string the app sees as `remote_addr` until a trusted
    /// `X-Forwarded-For` replaces it. It is cancellation safe: the accept loop
    /// drops this future whenever the scheduler channel dies.
    ///
    /// # Errors
    ///
    /// An I/O error ends the server, the same way a broken `http.chan` does.
    async fn accept(&mut self) -> io::Result<(TcpStream, String)> {
        let (stream, peer) = self.listener.accept().await?;
        // The response head and its body are written as separate TCP writes;
        // with Nagle on, a small body waits for the client's delayed ACK — a
        // fixed ~40 ms on every response (measured from a packet capture).
        // Turn it off on the accepted socket.
        stream.set_nodelay(true)?;
        Ok((stream, peer.to_string()))
    }
}

/// One live connection, counted for as long as it is held.
///
/// Dropping it, when the connection ends or its task unwinds, releases the count
/// and wakes a shutdown waiting for the last connection. Every path that counts a
/// connection goes through this type, so no wake-up depends on code that a panic
/// can skip.
struct LiveSlot {
    live: Arc<AtomicUsize>,
    idle: Arc<Notify>,
    /// How many connections were live before this one was counted.
    before: usize,
}

impl LiveSlot {
    fn enter(live: &Arc<AtomicUsize>, idle: &Arc<Notify>) -> Self {
        let before = live.fetch_add(1, Ordering::AcqRel);
        Self {
            live: Arc::clone(live),
            idle: Arc::clone(idle),
            before,
        }
    }
}

impl Drop for LiveSlot {
    fn drop(&mut self) {
        if self.live.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.idle.notify_waiters();
        }
    }
}

/// The HTTP/1.1 front end.
///
/// One `http.chan` client, one configuration, one event sink, any number of
/// connections. Everything here is `Send + Sync`, so connections can be served
/// from several tasks.
pub struct Server {
    chan: Chan,
    cfg: HttpConfig,
    emit: Emit,
    /// Connections currently being served, for `max_connections`.
    live: Arc<AtomicUsize>,
    /// Woken as each connection ends, so a shutdown can wait for `live` to reach
    /// zero without polling it.
    idle: Arc<Notify>,
    /// The bytes every connection's chunked bodies share (see [`BufferBudget`]).
    budget: Arc<BufferBudget>,
}

impl Server {
    /// Build a front end talking over `channel`, with the per-worker buffer
    /// budget of [`BUFFERED_BODY_BUDGET_BYTES`].
    ///
    /// `channel` is the front end's end of the `http.chan` socketpair; the
    /// scheduler holds the other end. Must be called from inside a Tokio
    /// runtime, because the channel reader and writer are tasks.
    pub fn new<C>(channel: C, cfg: HttpConfig, emit: Emit) -> Self
    where
        C: AsyncRead + AsyncWrite + Send + 'static,
    {
        Self::with_budget(
            channel,
            cfg,
            emit,
            BufferBudget::new(BUFFERED_BODY_BUDGET_BYTES),
        )
    }

    /// [`Server::new`] with the buffer budget given: the composition root's
    /// hand-over. Every connection of this server draws on `budget`.
    pub fn with_budget<C>(
        channel: C,
        cfg: HttpConfig,
        emit: Emit,
        budget: Arc<BufferBudget>,
    ) -> Self
    where
        C: AsyncRead + AsyncWrite + Send + 'static,
    {
        let chan = Chan::with_stream_buffer(channel, cfg.frame_limits, cfg.stream_buffer_bytes);
        Self {
            chan,
            cfg,
            emit,
            live: Arc::new(AtomicUsize::new(0)),
            idle: Arc::new(Notify::new()),
            budget,
        }
    }

    /// Serve one already-accepted connection until it ends.
    ///
    /// Returns `Err` only when `http.chan` has failed, which init treats as fatal
    /// outside a shutdown. A client that disconnects, or misbehaves, ends the connection and
    /// returns `Ok(())`.
    pub async fn serve_connection<IO>(
        &self,
        io: IO,
        remote_addr: impl Into<String>,
    ) -> Result<(), HttpError>
    where
        IO: AsyncRead + AsyncWrite + Unpin,
    {
        Conn::new(
            io,
            remote_addr.into(),
            &self.cfg,
            &self.emit,
            &self.chan,
            Arc::clone(&self.budget),
        )
        .run()
        .await
    }

    /// Accept connections forever, serving each one on its own task.
    ///
    /// The listener closes when the scheduler's end of `http.chan` is gone, and the
    /// connections still open get up to [`FLUSH_GRACE`] to finish. The scheduler
    /// hands over every response it owes before it leaves, so those responses are
    /// only waiting to be written.
    ///
    /// # Errors
    ///
    /// [`HttpError::ChannelClosed`] once `http.chan` is gone, and
    /// [`HttpError::Accept`] when the listener itself fails.
    pub async fn run(&self, mut listener: TcpAcceptor) -> Result<(), HttpError> {
        loop {
            let accepted = tokio::select! {
                result = listener.accept() => result,
                () = self.chan.closed() => break,
            };
            match accepted {
                Ok((io, peer)) => {
                    let slot = LiveSlot::enter(&self.live, &self.idle);
                    // Above the cap, one more client is still *answered* — a
                    // load balancer that gets a 503 can retry elsewhere, while
                    // one that gets a timeout can only count errors. The
                    // counting happens here so no connection is ever queued.
                    if slot.before >= self.cfg.max_connections {
                        drop(slot);
                        let emit = self.emit.clone();
                        tokio::spawn(async move { refuse_over_capacity(io, &peer, &emit).await });
                        continue;
                    }
                    let cfg = self.cfg.clone();
                    let emit = self.emit.clone();
                    let chan = self.chan.clone();
                    let budget = Arc::clone(&self.budget);
                    tokio::spawn(async move {
                        let _slot = slot;
                        let conn = Conn::new(io, peer, &cfg, &emit, &chan, budget);
                        let _ = conn.run().await;
                    });
                }
                Err(err) => return Err(HttpError::Accept(err)),
            }
        }
        // Nothing new is accepted from here on: the listener goes with the loop.
        drop(listener);
        self.flush().await;
        Err(HttpError::ChannelClosed)
    }

    /// Waits, for at most [`FLUSH_GRACE`], until no connection is live.
    async fn flush(&self) {
        let _ = tokio::time::timeout(FLUSH_GRACE, self.all_closed()).await;
    }

    /// Resolves once no connection is live, woken by each connection's end.
    async fn all_closed(&self) {
        loop {
            let notified = self.idle.notified();
            tokio::pin!(notified);
            // Registering before the check means a connection that ends between
            // the check and the wait still wakes this one.
            notified.as_mut().enable();
            if self.live.load(Ordering::Acquire) == 0 {
                return;
            }
            notified.await;
        }
    }
}

/// Answer one connection the server has no room for, and close it.
async fn refuse_over_capacity<IO>(mut io: IO, peer: &str, emit: &Emit)
where
    IO: AsyncRead + AsyncWrite + Unpin,
{
    // The refusal names the client the same way every other one does: the
    // peer's address, with its port left in `peer_addr` where `REMOTE_PORT`
    // comes from (CGI).
    emit_rejected(
        emit,
        &blastit_frame::peer_address(peer),
        503,
        RejectReason::Other("too_many_connections".into()),
    );
    let _ = io.write_all(&response::simple(503)).await;
    // Half-close as well, so the client sees the answer end rather than waiting
    // on a connection this server will never use.
    let _ = io.shutdown().await;
}

/// Serve HTTP/1.1 on the inherited listener until `http.chan` fails (§2.3).
///
/// `listener` is the socket init bound and `channel` is the front end's end of
/// `http.chan`. `cfg` comes from the environment (§8.2) and `emit` is the
/// events pipe.
///
/// # Errors
///
/// [`HttpError::ChannelClosed`] once the scheduler end goes away and the responses
/// already handed over are written (init treats it as fatal outside a shutdown),
/// and [`HttpError::Accept`] when the listener fails.
#[cfg(unix)]
pub async fn serve(
    listener: TcpListener,
    channel: tokio::net::UnixStream,
    cfg: HttpConfig,
    emit: Emit,
) -> Result<(), HttpError> {
    serve_with(TcpAcceptor::new(listener), channel, cfg, emit).await
}

/// [`serve`] with the channel left generic.
///
/// This is the same function: `serve` only fills in the channel init happens to
/// use. Tests drive it with a duplex stream standing in for the scheduler.
///
/// # Errors
///
/// The same as [`serve`].
pub async fn serve_with<C>(
    listener: TcpAcceptor,
    channel: C,
    cfg: HttpConfig,
    emit: Emit,
) -> Result<(), HttpError>
where
    C: AsyncRead + AsyncWrite + Send + 'static,
{
    Server::new(channel, cfg, emit).run(listener).await
}
