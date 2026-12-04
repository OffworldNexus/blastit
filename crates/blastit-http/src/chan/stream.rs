//! The client end of `http.chan`: the channel handle and the per-request
//! stream it hands out.

use std::collections::HashMap;
use std::sync::atomic::AtomicU32;
use std::sync::{Arc, Mutex};

use blastit_frame::{Frame, Limits, ReqHead};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, watch};

use super::shared::{Entry, Shared};
use super::tasks::{reader_task, writer_task};
use crate::error::HttpError;

/// Frames that may wait for the writer task before the connections sending them
/// wait too. This is the *request* direction, where waiting is exactly the
/// backpressure a body upload should feel.
const WRITE_QUEUE: usize = 64;

/// The client end of `http.chan`.
///
/// Cloning is cheap: every clone talks over the same socketpair.
#[derive(Clone)]
pub struct Chan {
    shared: Arc<Shared>,
}

impl Chan {
    /// Start the reader and writer tasks on `io`.
    ///
    /// `io` is the front end's end of the `http.chan` socketpair; the scheduler
    /// holds the other end. Must be called from inside a Tokio runtime.
    pub fn new<IO>(io: IO, limits: Limits) -> Self
    where
        IO: AsyncRead + AsyncWrite + Send + 'static,
    {
        Self::with_stream_buffer(io, limits, crate::HttpConfig::default().stream_buffer_bytes)
    }

    /// [`Chan::new`] with the per-stream response buffer spelled out.
    pub fn with_stream_buffer<IO>(io: IO, limits: Limits, stream_buffer_bytes: usize) -> Self
    where
        IO: AsyncRead + AsyncWrite + Send + 'static,
    {
        let (out, outgoing) = mpsc::channel(WRITE_QUEUE);
        let (cancels, urgent) = mpsc::unbounded_channel();
        let (alive, _) = watch::channel(true);
        let shared = Arc::new(Shared {
            limits,
            out,
            cancels,
            streams: Mutex::new(HashMap::new()),
            alive,
            next_id: AtomicU32::new(1),
            stream_buffer_bytes,
        });

        let (reader, writer) = tokio::io::split(io);
        tokio::spawn(writer_task(writer, outgoing, urgent, shared.clone()));
        tokio::spawn(reader_task(reader, shared.clone()));

        Self { shared }
    }

    /// The frame size limit this channel was opened with.
    pub fn limits(&self) -> Limits {
        self.shared.limits
    }

    /// Open a stream for one request.
    ///
    /// `None` means every `u32` stream id is in flight, which only a front end
    /// that never finishes a request can reach; the caller answers `503`.
    ///
    /// The id is reserved immediately, so it cannot be handed to another
    /// request even before the first frame is written.
    pub fn open(&self) -> Option<Stream> {
        let (sender, incoming) = mpsc::unbounded_channel();
        let (abort, aborted) = watch::channel(false);
        let (credit, credited) = watch::channel(u64::from(blastit_frame::INITIAL_WINDOW));
        let id = self.shared.allocate(sender, abort.clone(), credit)?;
        Some(Stream {
            shared: self.shared.clone(),
            id,
            incoming,
            pending: None,
            abort,
            aborted,
            credit: credited,
        })
    }

    /// Whether the scheduler end is gone.
    pub fn is_closed(&self) -> bool {
        !self.shared.is_alive()
    }

    /// Wait until the scheduler end is gone.
    pub async fn closed(&self) {
        let mut alive = self.shared.alive.subscribe();
        loop {
            // Scope the read guard: holding it across the await below would
            // block the very task that is trying to mark the channel closed.
            if !*alive.borrow_and_update() {
                return;
            }
            if alive.changed().await.is_err() {
                return;
            }
        }
    }
}

/// One request/response exchange on `http.chan`.
///
/// Dropping the stream releases the id and makes the channel reader drop
/// anything that still arrives for it — which is exactly what should happen
/// when the client has gone away.
pub struct Stream {
    shared: Arc<Shared>,
    id: u32,
    incoming: mpsc::UnboundedReceiver<Frame>,
    /// A response frame that arrived while the request body was still being
    /// uploaded, and that [`Stream::recv`] must hand over first.
    ///
    /// The scheduler answers a request it can settle from the head alone (a
    /// `400`/`404`/`413`/`503`/`504`) without waiting for the upload. Keeping
    /// that frame here lets the connection stop reading the client socket and
    /// relay the answer without losing the head (`R13`, design §4.2 D.1).
    pending: Option<Frame>,
    /// Held as well as watched, so the flag's channel cannot close before the
    /// stream does: "not aborted yet" must never be mistaken for "aborted".
    abort: watch::Sender<bool>,
    aborted: watch::Receiver<bool>,
    /// Total request-body credit granted for this stream, `INITIAL_WINDOW`
    /// plus every `WINDOW` the scheduler has forwarded.
    credit: watch::Receiver<u64>,
}

/// What ended a wait for response traffic while a request body is uploading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UploadWait {
    /// A response frame arrived and is kept for [`Stream::recv`]: the scheduler
    /// answered before the upload finished.
    Response,
    /// More request-body credit was granted.
    Credit,
    /// No more traffic can arrive: the stream failed, or the channel is gone.
    Closed,
}

impl Stream {
    /// The id every frame of this request carries.
    pub fn id(&self) -> u32 {
        self.id
    }

    /// Send `REQ_HEAD`, which starts the request.
    pub async fn send_head(&mut self, head: ReqHead) -> Result<(), HttpError> {
        self.send_frame(Frame::ReqHead(head)).await
    }

    /// Send a `REQ_BODY` frame.
    pub async fn send_body(&mut self, body: Vec<u8>) -> Result<(), HttpError> {
        self.send_frame(Frame::ReqBody(body)).await
    }

    /// Send `REQ_END`: the request body is complete.
    pub async fn send_end(&mut self) -> Result<(), HttpError> {
        self.send_frame(Frame::ReqEnd).await
    }

    /// Send one already-built frame, for a caller that has to measure it before
    /// sending it.
    ///
    /// A connection sizes a request head with
    /// [`Limits::encoded_len`](blastit_frame::Limits::encoded_len) before it
    /// knows whether the frame fits; going through [`Stream::send_head`] then
    /// would mean rebuilding the frame from a clone. Handing over the frame the
    /// connection already holds keeps the head to the one conversion it needs
    /// and leaves the writer to encode it exactly once.
    pub async fn send_frame(&self, frame: Frame) -> Result<(), HttpError> {
        if !self.shared.is_alive() {
            return Err(HttpError::ChannelClosed);
        }
        self.shared
            .out
            .send((self.id, frame))
            .await
            .map_err(|_| HttpError::ChannelClosed)
    }

    /// Send `CANCEL`: the client went away or the response was given up on.
    ///
    /// A cancel never waits: it goes out ahead of anything still queued for the
    /// writer, because the scheduler should stop working on this request first.
    pub async fn send_cancel(&self) -> Result<(), HttpError> {
        if !self.shared.is_alive() {
            return Err(HttpError::ChannelClosed);
        }
        self.shared
            .cancels
            .send((self.id, Frame::Cancel))
            .map_err(|_| HttpError::ChannelClosed)
    }

    /// Grant the scheduler `bytes` more response-body credit for this stream.
    ///
    /// A window is a control frame, so it does not wait behind body frames on
    /// the writer's queue; it cannot block at all.
    ///
    /// # Errors
    ///
    /// [`HttpError::ChannelClosed`] once the scheduler end is gone.
    pub fn send_window(&self, bytes: u32) -> Result<(), HttpError> {
        debug_assert!(bytes > 0, "a window grants at least one byte");
        if !self.shared.is_alive() {
            return Err(HttpError::ChannelClosed);
        }
        self.shared
            .cancels
            .send((self.id, Frame::Window { bytes }))
            .map_err(|_| HttpError::ChannelClosed)
    }

    /// Total request-body credit granted for this stream so far.
    ///
    /// A connection subtracts what it has already sent to know what is left.
    pub fn credit(&self) -> u64 {
        *self.credit.borrow()
    }

    /// Wait until more request-body credit is granted.
    ///
    /// Returns `true` once the total changes, so the caller re-reads
    /// [`Stream::credit`]. `false` means no credit can ever arrive: the stream
    /// failed, or the scheduler end is gone.
    pub async fn more_credit(&mut self) -> bool {
        self.credit.changed().await.is_ok()
    }

    /// Response bytes received but not yet handed to the client.
    ///
    /// Zero means nothing of this stream is waiting in the queue, so a sender
    /// that has stopped is stopping for credit rather than for work.
    pub fn queued_bytes(&self) -> usize {
        self.shared
            .streams()
            .get(&self.id)
            .map_or(0, |entry| entry.buffered)
    }

    /// Whether a response frame is already waiting, keeping it for [`Stream::recv`].
    ///
    /// An upload uses this between frames: any response that arrives while the
    /// client body is still being read means the scheduler has answered the
    /// request early, so the connection must stop reading the client socket
    /// (`R13`).
    pub fn try_peek_response(&mut self) -> bool {
        if self.pending.is_some() {
            return true;
        }
        match self.incoming.try_recv() {
            Ok(frame) => {
                self.pending = Some(frame);
                true
            }
            Err(_) => false,
        }
    }

    /// Waits for a response frame, keeping it for [`Stream::recv`].
    ///
    /// `false` means no response can ever arrive — the stream failed, or the
    /// channel is gone — which an upload treats as the end of the connection.
    /// Cancel safe: the frame is only taken once the wait completes.
    pub async fn wait_response(&mut self) -> bool {
        if self.pending.is_some() {
            return true;
        }
        match self.incoming.recv().await {
            Some(frame) => {
                self.pending = Some(frame);
                true
            }
            None => false,
        }
    }

    /// Waits for whichever comes first while a body is uploading: a response
    /// frame, more request-body credit, or the end of the stream.
    ///
    /// Both interests share one wait so an upload can stop reading the client
    /// socket the moment the scheduler answers (`R13`), without a second task
    /// racing the credit watch.
    pub async fn wait_upload(&mut self) -> UploadWait {
        if self.pending.is_some() {
            return UploadWait::Response;
        }
        tokio::select! {
            frame = self.incoming.recv() => match frame {
                Some(frame) => {
                    self.pending = Some(frame);
                    UploadWait::Response
                }
                None => UploadWait::Closed,
            },
            changed = self.credit.changed() => {
                if changed.is_err() {
                    return UploadWait::Closed;
                }
                // Mark the grant seen, so a caller that re-arms this wait does
                // not spin on a change it has already been told about.
                self.credit.borrow_and_update();
                UploadWait::Credit
            },
        }
    }

    /// The next frame of this stream's response.
    ///
    /// `Ok(None)` means no further frame can arrive: the scheduler end is gone,
    /// or this stream was failed because its client stopped reading. Frames
    /// that were already received before either happened are still delivered —
    /// a response that is half written is worth finishing as far as it goes,
    /// and the caller closes the connection afterwards.
    ///
    /// The caller owes the stream a [`Stream::release`] once the frame is off
    /// its hands: that is what keeps the per-stream buffer measuring bytes
    /// received but not yet written to the client.
    pub async fn recv(&mut self) -> Result<Option<Frame>, HttpError> {
        if !self.registered() && *self.aborted.borrow() {
            // The stream was failed: what is still queued is what must be
            // dropped rather than written.
            self.pending = None;
            return Ok(None);
        }
        if let Some(frame) = self.pending.take() {
            return Ok(Some(frame));
        }
        let frame = self.incoming.recv().await;
        let Some(frame) = frame else {
            return Ok(None);
        };
        if !self.registered() && *self.aborted.borrow() {
            // The stream was failed: what is still queued is what must be
            // dropped rather than written.
            return Ok(None);
        }
        Ok(Some(frame))
    }

    /// Account for a frame the connection is done with.
    ///
    /// Called once the frame has been written to the client, or once it has
    /// been deliberately dropped, so a stream that no longer holds anything
    /// back is never failed for being over its buffer.
    pub fn release(&self, frame: &Frame) {
        let weight = Entry::weight(frame);
        if weight == 0 {
            return;
        }
        if let Some(entry) = self.shared.streams().get_mut(&self.id) {
            entry.buffered = entry.buffered.saturating_sub(weight);
        }
    }

    /// Whether this stream is still registered with the channel.
    fn registered(&self) -> bool {
        self.shared.streams().contains_key(&self.id)
    }

    /// Wait until `http.chan` itself is gone.
    ///
    /// A body that is still arriving has nobody left to read it, so the
    /// connection stops instead of waiting for a client that the scheduler can
    /// no longer answer.
    pub async fn closed(&self) {
        let mut alive = self.shared.alive.subscribe();
        loop {
            if !*alive.borrow_and_update() {
                return;
            }
            if alive.changed().await.is_err() {
                return;
            }
        }
    }

    /// Wait until this stream failed, so a connection can stop early.
    ///
    /// Used where a connection writes to a client that may not be reading: the
    /// reader fails the stream once the response buffer is full, and the write
    /// is abandoned instead of waiting for a client that never reads.
    pub async fn aborted(&self) {
        // The flag's channel is kept alive by this stream, so a closed channel
        // here can only mean the flag was set... but stay total anyway: waking
        // up is always safe, waking up wrongly is not.
        if *self.abort.borrow() {
            return;
        }
        let mut aborted = self.aborted.clone();
        loop {
            if *aborted.borrow_and_update() {
                return;
            }
            match aborted.changed().await {
                Ok(()) => {}
                Err(_) => std::future::pending().await,
            }
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.shared.streams().remove(&self.id);
    }
}
