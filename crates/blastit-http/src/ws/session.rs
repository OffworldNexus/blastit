//! The socket after the `101`: RFC 6455 framing on the client side, and the
//! scheduler's `WS_*` frames on the other (ADR-0018 point 8).
//!
//! Client bytes go through `blastit-ws`'s client decoder. Each whole message
//! becomes one `WS_RECV`, only while the view holds credit for it and fewer than
//! `WS_INBOUND_MESSAGES` are still waiting; otherwise it is held, and the client's
//! socket is not read until the view admits one. A view's `WS_SEND` message is
//! written as one server frame, and `WINDOW` is granted as those bytes reach the
//! client. A view's close is written, and the socket waits a short while for the
//! client's close before `WS_DISCONNECT` goes out.
//!
//! Every byte the decoder or a held message keeps is charged to the front end's
//! shared buffer budget, so a socket cannot hold memory the budget does not see.

use std::time::Duration;

use blastit_frame::{Frame, INITIAL_WINDOW, WS_INBOUND_MESSAGES, WsMessage, WsOutput};
use blastit_ws::{
    CLOSE_GOING_AWAY, CLOSE_INTERNAL_ERROR, CLOSE_NORMAL, Decoder, Error as WsError, Event, Limits,
    OP_BINARY, OP_CLOSE, OP_PONG, OP_TEXT, Role, encode_frame,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::{Instant, sleep_until, timeout};

use crate::chan::{Stream, UploadWait};
use crate::config::HttpConfig;
use crate::conn::Reservation;

/// How long a socket whose view closed waits for the client's close frame, and
/// how long any close frame may take to be written.
const CLOSE_WAIT: Duration = Duration::from_secs(2);

/// How long the lingering shutdown reads what the client still sends, so the
/// close frame is not lost to a reset.
const LINGER: Duration = Duration::from_millis(500);

/// Client pings and pongs answered or counted per second. Beyond that they are
/// dropped unanswered, so a flood costs the view nothing and keeps no socket
/// alive.
const CONTROL_PER_SECOND: u32 = 10;

/// Response-body credit, in bytes, at or below which the grant is sent (the
/// same low-water mark as the HTTP relay).
const WINDOW_LOW_WATER: u64 = 64 * 1024;

/// Client bytes read in one go.
const READ_CHUNK: usize = 16 * 1024;

/// The close code of a socket the front end ends because the shared buffer
/// budget is full: `1013`, try again later.
const CLOSE_TRY_AGAIN: u16 = 1013;

/// The reason of a `1013` for the buffer budget.
const BUDGET_REASON: &[u8] = b"blastit: buffer full, try again";

/// Runs the socket until it ends, then lingers and closes the TCP connection.
///
/// `budget` is the connection's share of the shared buffer budget. It is dropped
/// with the socket, which gives back whatever it still held.
pub(crate) async fn run<IO>(io: &mut IO, stream: &mut Stream, cfg: &HttpConfig, budget: Reservation)
where
    IO: AsyncRead + AsyncWrite + Unpin,
{
    let done = Session::new(&mut *io, &mut *stream, cfg, budget)
        .drive()
        .await;
    if let Done::Disconnect(code) = done {
        let _ = stream.send_frame(Frame::WsDisconnect { code }).await;
    }
    linger(io).await;
}

/// How the socket ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Done {
    /// Send `WS_DISCONNECT` with this code, then close.
    Disconnect(u16),
    /// The scheduler has no use for the stream any more: close without a word.
    Gone,
}

/// A view close that was written: the socket waits for the client until
/// `deadline`, then ends with `code`.
#[derive(Debug, Clone, Copy)]
struct Closing {
    code: u16,
    deadline: Instant,
}

/// What woke the socket's loop.
enum Wake {
    /// The scheduler has something: a frame, or credit.
    Scheduler(UploadWait),
    /// The client's socket was read (or failed).
    Client(std::io::Result<usize>),
    /// The idle or close-wait deadline passed.
    Timer,
}

/// The state of one open websocket.
struct Session<'a, IO> {
    io: &'a mut IO,
    stream: &'a mut Stream,
    cfg: &'a HttpConfig,
    decoder: Decoder,
    /// `WS_RECV` credit the view has taken, in the scheduler's terms.
    sent_up: u64,
    /// `WS_RECV` messages sent to the view.
    sent_msgs: u64,
    /// Bytes written to the client that have not been granted back to the view.
    owed: u64,
    /// One client message held back: no credit for it, or too many waiting.
    held: Option<WsMessage>,
    /// Set once the view has closed.
    closing: Option<Closing>,
    /// The last frame either way: the idle clock.
    last_activity: Instant,
    control: ControlBudget,
    /// This connection's share of the shared buffer budget.
    budget: Reservation,
    /// The bytes currently charged to `budget`.
    reserved: usize,
}

impl<'a, IO> Session<'a, IO>
where
    IO: AsyncRead + AsyncWrite + Unpin,
{
    fn new(
        io: &'a mut IO,
        stream: &'a mut Stream,
        cfg: &'a HttpConfig,
        budget: Reservation,
    ) -> Self {
        let limit = max_message(cfg, stream.id());
        Self {
            io,
            stream,
            cfg,
            decoder: Decoder::new(Role::Client, Limits::new(limit)),
            sent_up: 0,
            sent_msgs: 0,
            owed: 0,
            held: None,
            closing: None,
            last_activity: Instant::now(),
            control: ControlBudget::default(),
            budget,
            reserved: 0,
        }
    }

    /// Serve the socket until it ends.
    async fn drive(&mut self) -> Done {
        let mut buf = [0u8; READ_CHUNK];
        loop {
            if !self.sync_budget() {
                return self.budget_full().await;
            }
            if let Some(done) = self.process().await {
                return done;
            }
            self.grant();
            let deadline = self.deadline();
            match self.wake(deadline, &mut buf).await {
                Wake::Scheduler(UploadWait::Response) => {
                    let frame = match self.stream.recv().await {
                        Ok(Some(frame)) => frame,
                        _ => return self.scheduler_gone().await,
                    };
                    let done = self.on_view(&frame).await;
                    self.stream.release(&frame);
                    if let Some(done) = done {
                        return done;
                    }
                }
                Wake::Scheduler(UploadWait::Credit) => {}
                Wake::Scheduler(UploadWait::Closed) => return self.scheduler_gone().await,
                Wake::Client(Ok(0)) | Wake::Client(Err(_)) => {
                    return Done::Disconnect(CLOSE_GOING_AWAY);
                }
                Wake::Client(Ok(read)) => self.decoder.push(&buf[..read]),
                Wake::Timer => return self.timed_out().await,
            }
        }
    }

    /// Wait for the scheduler, the client, or the deadline. The client's socket
    /// is only read while no message is held, so a held socket stalls.
    async fn wake(&mut self, deadline: Instant, buf: &mut [u8]) -> Wake {
        let reading = self.held.is_none();
        let Self { io, stream, .. } = self;
        tokio::select! {
            waited = stream.wait_upload() => Wake::Scheduler(waited),
            read = async {
                if reading {
                    io.read(buf).await
                } else {
                    std::future::pending().await
                }
            } => Wake::Client(read),
            () = sleep_until(deadline) => Wake::Timer,
        }
    }

    /// Decode and act on every event the client has sent, until a message has
    /// to wait or the decoder needs more bytes.
    async fn process(&mut self) -> Option<Done> {
        if let Some(done) = self.flush_held().await {
            return Some(done);
        }
        while self.held.is_none() {
            match self.decoder.next_event() {
                Ok(Some(event)) => {
                    if let Some(done) = self.on_event(event).await {
                        return Some(done);
                    }
                }
                Ok(None) => break,
                Err(error) => return Some(self.refused(error).await),
            }
        }
        None
    }

    /// Send the held message, once it may go.
    async fn flush_held(&mut self) -> Option<Done> {
        let message = self.held.take()?;
        if self.may_send(&message) {
            return self.send_message(message).await;
        }
        self.held = Some(message);
        None
    }

    async fn on_event(&mut self, event: Event) -> Option<Done> {
        match event {
            Event::Text(text) => self.client_message(WsMessage::Text(text)).await,
            Event::Binary(bytes) => self.client_message(WsMessage::Bytes(bytes)).await,
            Event::Ping(payload) => {
                if !self.control.allow(Instant::now()) {
                    return None;
                }
                self.last_activity = Instant::now();
                if self.closing.is_none()
                    && !self
                        .write_frame(OP_PONG, &payload, self.cfg.keepalive_timeout)
                        .await
                {
                    return Some(Done::Disconnect(CLOSE_GOING_AWAY));
                }
                None
            }
            Event::Pong(_) => {
                if self.control.allow(Instant::now()) {
                    self.last_activity = Instant::now();
                }
                None
            }
            Event::Close { code, .. } => Some(self.client_closed(code).await),
        }
    }

    /// A client message: sent when the view may take it, held otherwise. After
    /// the view has closed, nothing more reaches it.
    async fn client_message(&mut self, message: WsMessage) -> Option<Done> {
        self.last_activity = Instant::now();
        if self.closing.is_some() {
            return None;
        }
        if self.may_send(&message) {
            return self.send_message(message).await;
        }
        self.held = Some(message);
        None
    }

    /// Whether the view may take `message` now: its credit covers the message,
    /// and fewer than [`WS_INBOUND_MESSAGES`] are still waiting for it.
    fn may_send(&self, message: &WsMessage) -> bool {
        u64::from(message.credit()) <= self.credit()
            && self.waiting() < u64::try_from(WS_INBOUND_MESSAGES).unwrap_or(u64::MAX)
    }

    /// `WS_RECV` messages sent that the scheduler has not admitted yet.
    fn waiting(&self) -> u64 {
        self.sent_msgs.saturating_sub(self.stream.admitted())
    }

    async fn send_message(&mut self, message: WsMessage) -> Option<Done> {
        let cost = u64::from(message.credit());
        match self.stream.send_frame(Frame::WsRecv(message)).await {
            Ok(()) => {
                self.sent_up += cost;
                self.sent_msgs += 1;
                None
            }
            Err(_) => Some(Done::Gone),
        }
    }

    /// The client's close: echoed unless the view closed first, and the
    /// `WS_DISCONNECT` carries its code (`1000` for a close with none).
    async fn client_closed(&mut self, code: Option<u16>) -> Done {
        if self.closing.is_none() {
            let payload = code.map_or_else(Vec::new, |code| code.to_be_bytes().to_vec());
            let _ = self.write_frame(OP_CLOSE, &payload, CLOSE_WAIT).await;
        }
        Done::Disconnect(code.unwrap_or(CLOSE_NORMAL))
    }

    /// The client broke the framing: close with the decoder's code and reason,
    /// then tell the view the same code.
    async fn refused(&mut self, error: WsError) -> Done {
        let code = error.code();
        self.send_close(code, error.text().as_bytes()).await;
        Done::Disconnect(code)
    }

    /// A frame from the view, by the scheduler. Returns `Some` when the socket
    /// ends.
    async fn on_view(&mut self, frame: &Frame) -> Option<Done> {
        match frame {
            Frame::WsSend(WsOutput::Message(message)) => {
                if self.closing.is_some() {
                    return None;
                }
                let (opcode, data) = match message {
                    WsMessage::Text(text) => (OP_TEXT, text.as_bytes()),
                    WsMessage::Bytes(bytes) => (OP_BINARY, bytes.as_slice()),
                };
                if !self
                    .write_frame(opcode, data, self.cfg.keepalive_timeout)
                    .await
                {
                    return Some(Done::Disconnect(CLOSE_GOING_AWAY));
                }
                // The view spent the message's credit, so it is owed back once written.
                self.owed += u64::from(message.credit());
                None
            }
            Frame::WsSend(WsOutput::Close { code, reason }) => {
                if self.closing.is_some() {
                    return None;
                }
                self.held = None;
                let mut payload = code.to_be_bytes().to_vec();
                payload.extend_from_slice(reason.as_bytes());
                if !self.write_frame(OP_CLOSE, &payload, CLOSE_WAIT).await {
                    return Some(Done::Disconnect(CLOSE_GOING_AWAY));
                }
                self.closing = Some(Closing {
                    code: *code,
                    deadline: Instant::now() + CLOSE_WAIT,
                });
                None
            }
            _ => None,
        }
    }

    /// The scheduler ended the stream without a close: say so, and go.
    async fn scheduler_gone(&mut self) -> Done {
        self.send_close(CLOSE_INTERNAL_ERROR, b"server error").await;
        Done::Gone
    }

    /// The idle clock ran out, or the view's close went unanswered.
    async fn timed_out(&mut self) -> Done {
        match self.closing {
            Some(closing) => Done::Disconnect(closing.code),
            None => {
                self.send_close(CLOSE_GOING_AWAY, b"idle timeout").await;
                Done::Disconnect(CLOSE_GOING_AWAY)
            }
        }
    }

    /// The shared buffer budget cannot hold what this socket keeps: close `1013`.
    async fn budget_full(&mut self) -> Done {
        self.send_close(CLOSE_TRY_AGAIN, BUDGET_REASON).await;
        Done::Disconnect(CLOSE_TRY_AGAIN)
    }

    /// Charge the bytes the decoder and the held message keep to the budget, and
    /// give back what they no longer keep. `false` when the budget cannot hold them.
    fn sync_budget(&mut self) -> bool {
        let held = self.held.as_ref().map_or(0, payload_len);
        let want = self.decoder.retained() + held;
        if want > self.reserved {
            if !self.budget.grow(want - self.reserved) {
                return false;
            }
        } else {
            self.budget.release(self.reserved - want);
        }
        self.reserved = want;
        true
    }

    /// The deadline the loop waits for: the close-wait while the view's close is
    /// out, the idle clock otherwise.
    fn deadline(&self) -> Instant {
        match self.closing {
            Some(closing) => closing.deadline,
            None => self.last_activity + self.cfg.keepalive_timeout,
        }
    }

    /// `WINDOW` credit the view has spent and the client has received, granted
    /// back once the view is running low (the HTTP relay's policy).
    fn grant(&mut self) {
        let remaining = u64::from(INITIAL_WINDOW).saturating_sub(self.owed);
        if self.owed == 0 || remaining > WINDOW_LOW_WATER {
            return;
        }
        let bytes = u32::try_from(self.owed).unwrap_or(u32::MAX);
        if self.stream.send_window(bytes).is_ok() {
            self.owed -= u64::from(bytes);
        }
    }

    /// `WS_RECV` credit the view has not spent yet.
    fn credit(&self) -> u64 {
        self.stream.credit().saturating_sub(self.sent_up)
    }

    /// Write one server frame within `limit`. `false` when the client is gone or
    /// did not take the frame in time.
    async fn write_frame(&mut self, opcode: u8, payload: &[u8], limit: Duration) -> bool {
        let wire = encode_frame(opcode, payload, None);
        let written = tokio::select! {
            result = timeout(limit, self.io.write_all(&wire)) => matches!(result, Ok(Ok(()))),
            () = self.stream.aborted() => false,
        };
        if written {
            self.last_activity = Instant::now();
        }
        written
    }

    /// A close frame, unless one has already gone out. Bounded by [`CLOSE_WAIT`]:
    /// a client that stopped reading must not hold a close for a whole idle period.
    async fn send_close(&mut self, code: u16, reason: &[u8]) {
        if self.closing.is_some() {
            return;
        }
        let mut payload = code.to_be_bytes().to_vec();
        payload.extend_from_slice(reason);
        let _ = self.write_frame(OP_CLOSE, &payload, CLOSE_WAIT).await;
    }
}

/// The most payload one `WS_RECV` may carry: the frame limit less the frame's
/// own header and fields, and never more than one window of credit. A larger
/// client message is refused with `1009` before anything reaches the view.
fn max_message(cfg: &HttpConfig, id: u32) -> usize {
    let overhead = cfg
        .frame_limits
        .encoded_len(&Frame::WsRecv(WsMessage::Bytes(Vec::new())), id)
        .unwrap_or(usize::MAX);
    let window = usize::try_from(INITIAL_WINDOW).unwrap_or(usize::MAX);
    cfg.frame_limits
        .max_frame()
        .saturating_sub(overhead)
        .min(window)
}

/// The payload bytes of a message, as the decoder and the budget count them.
fn payload_len(message: &WsMessage) -> usize {
    match message {
        WsMessage::Text(text) => text.len(),
        WsMessage::Bytes(bytes) => bytes.len(),
    }
}

/// At most [`CONTROL_PER_SECOND`] client control frames a second count, and are
/// answered; the rest are ignored.
#[derive(Debug, Default)]
struct ControlBudget {
    window: Option<Instant>,
    used: u32,
}

impl ControlBudget {
    fn allow(&mut self, now: Instant) -> bool {
        match self.window {
            Some(start) if now.duration_since(start) < Duration::from_secs(1) => {}
            _ => {
                self.window = Some(now);
                self.used = 0;
            }
        }
        if self.used < CONTROL_PER_SECOND {
            self.used += 1;
            true
        } else {
            false
        }
    }
}

/// Shut the write side, then read what the client still sends for at most
/// [`LINGER`], so that a close frame is not lost to a reset.
async fn linger<IO>(io: &mut IO)
where
    IO: AsyncRead + AsyncWrite + Unpin,
{
    let _ = io.shutdown().await;
    let mut sink = [0u8; 1024];
    let _ = timeout(LINGER, async {
        while let Ok(read) = io.read(&mut sink).await {
            if read == 0 {
                break;
            }
        }
    })
    .await;
}
