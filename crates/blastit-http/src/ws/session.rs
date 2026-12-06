//! The socket after the `101`: RFC 6455 framing on the client side, and the
//! scheduler's `WS_*` frames on the other (ADR-0018 point 8).
//!
//! Client bytes go through `blastit-ws`'s client decoder. Each whole message, and
//! each pong that answers the outstanding ping, becomes one `WS_RECV` (a message,
//! or `WS_PONG`), only while the view holds credit for it and fewer than
//! `WS_INBOUND_MESSAGES` are still waiting; otherwise it is held, and the client's
//! socket is not read until the view admits one. A view's `WS_SEND` message is
//! written as one server frame, and `WINDOW` is granted as those bytes reach the
//! client. A view's ping is written as a ping (see [`super::heartbeat`]). Every
//! close, and the wait for the client's reply to one, is in [`super::close`].
//!
//! Every byte the decoder or a held item keeps is charged to the front end's
//! shared buffer budget, so a socket cannot hold memory the budget does not see.

use std::time::Duration;

use blastit_frame::{Frame, INITIAL_WINDOW, WS_INBOUND_MESSAGES, WsMessage, WsOutput};
use blastit_ws::{
    CLOSE_GOING_AWAY, CLOSE_INTERNAL_ERROR, Decoder, Event, Limits, OP_BINARY, OP_CLOSE, OP_PING,
    OP_PONG, OP_TEXT, Role, encode_frame,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::{Instant, sleep_until, timeout};

use super::close::{CLOSE_WAIT, Closing, close_wait, linger};
use super::heartbeat::{ControlBudget, Heartbeat};
use super::inbound::Inbound;
use crate::chan::{Stream, UploadWait};
use crate::config::HttpConfig;
use crate::conn::Reservation;

/// Response-body credit, in bytes, at or below which the grant is sent (the
/// same low-water mark as the HTTP relay).
const WINDOW_LOW_WATER: u64 = 64 * 1024;

/// Client bytes read in one go.
const READ_CHUNK: usize = 16 * 1024;

/// Runs the socket until it ends, then lingers and closes the TCP connection.
///
/// A `1001` (going away) shuts the TCP connection before `WS_DISCONNECT` reaches
/// the view, so the slot is given back first. Any other close tells the view first.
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
    match done {
        Done::Disconnect(CLOSE_GOING_AWAY) => {
            linger(io).await;
            let _ = stream
                .send_frame(Frame::WsDisconnect {
                    code: CLOSE_GOING_AWAY,
                })
                .await;
        }
        Done::Disconnect(code) => {
            let _ = stream.send_frame(Frame::WsDisconnect { code }).await;
            linger(io).await;
        }
        // The scheduler ended the stream without a word, so it may be waiting on
        // this socket's `WS_DISCONNECT` (a drain does). It drops the report when
        // the request is already gone.
        Done::Gone => {
            let _ = stream
                .send_frame(Frame::WsDisconnect {
                    code: CLOSE_INTERNAL_ERROR,
                })
                .await;
            linger(io).await;
        }
    }
}

/// How the socket ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Done {
    /// Send `WS_DISCONNECT` with this code, then close.
    Disconnect(u16),
    /// The scheduler has no use for the stream any more (it ended the stream, or a
    /// frame could not be handed to it): the view is told `WS_DISCONNECT` with
    /// `1011` (internal error), as [`run`] does, and the socket lingers before it
    /// closes.
    Gone,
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

/// The state of one open websocket. Its close machinery is in [`super::close`].
pub(super) struct Session<'a, IO> {
    io: &'a mut IO,
    stream: &'a mut Stream,
    cfg: &'a HttpConfig,
    decoder: Decoder,
    /// `WS_RECV` credit the view has taken, in the scheduler's terms.
    sent_up: u64,
    /// `WS_RECV` items sent to the view.
    sent_msgs: u64,
    /// Bytes written to the client that have not been granted back to the view.
    owed: u64,
    /// One client item held back: no credit for it, or too many waiting.
    held: Option<Inbound>,
    /// Set once a close has been written.
    pub(super) closing: Option<Closing>,
    /// The last client data, close or relayed pong: the idle clock.
    last_activity: Instant,
    /// The client's own pings, answered within a budget.
    control: ControlBudget,
    /// The ping the view sent and the client has not answered.
    heartbeat: Heartbeat,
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
            heartbeat: Heartbeat::default(),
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
                Wake::Timer => {
                    if let Some(done) = self.timed_out().await {
                        return done;
                    }
                }
            }
        }
    }

    /// Wait for the scheduler, the client, or the deadline. The client's socket
    /// is only read while no item is held, so a held socket stalls.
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

    /// Decode and act on every event the client has sent, until an item has to
    /// wait or the decoder needs more bytes.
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

    /// Send the held item, once it may go.
    async fn flush_held(&mut self) -> Option<Done> {
        let item = self.held.take()?;
        if self.may_send(&item) {
            return self.send_item(item).await;
        }
        self.held = Some(item);
        None
    }

    async fn on_event(&mut self, event: Event) -> Option<Done> {
        match event {
            Event::Text(text) => {
                self.client_item(Inbound::Message(WsMessage::Text(text)))
                    .await
            }
            Event::Binary(bytes) => {
                self.client_item(Inbound::Message(WsMessage::Bytes(bytes)))
                    .await
            }
            Event::Ping(payload) => self.answer_ping(&payload).await,
            Event::Pong(payload) => {
                if !self.heartbeat.answer(&payload) {
                    return None;
                }
                self.client_item(Inbound::Pong(payload)).await
            }
            Event::Close { code, .. } => Some(self.client_closed(code).await),
        }
    }

    /// The client's ping is answered, within the control budget, and never reaches
    /// the view. It does not reset the idle clock: only data, closes and relayed
    /// pongs do.
    async fn answer_ping(&mut self, payload: &[u8]) -> Option<Done> {
        if !self.control.allow(Instant::now()) {
            return None;
        }
        if self.closing.is_none()
            && !self
                .write_frame(OP_PONG, payload, self.cfg.keepalive_timeout)
                .await
        {
            return Some(Done::Disconnect(CLOSE_GOING_AWAY));
        }
        None
    }

    /// A client message or relayed pong: sent when the view may take it, held
    /// otherwise. After the view has closed, nothing more reaches it.
    async fn client_item(&mut self, item: Inbound) -> Option<Done> {
        self.last_activity = Instant::now();
        if self.closing.is_some() {
            return None;
        }
        if self.may_send(&item) {
            return self.send_item(item).await;
        }
        self.held = Some(item);
        None
    }

    /// Whether the view may take `item` now: its credit covers the item, and fewer
    /// than [`WS_INBOUND_MESSAGES`] are still waiting for it.
    fn may_send(&self, item: &Inbound) -> bool {
        u64::from(item.credit()) <= self.credit()
            && self.waiting() < u64::try_from(WS_INBOUND_MESSAGES).unwrap_or(u64::MAX)
    }

    /// `WS_RECV` items sent that the scheduler has not admitted yet.
    fn waiting(&self) -> u64 {
        self.sent_msgs.saturating_sub(self.stream.admitted())
    }

    async fn send_item(&mut self, item: Inbound) -> Option<Done> {
        let cost = u64::from(item.credit());
        match self.stream.send_frame(item.into_frame()).await {
            Ok(()) => {
                self.sent_up += cost;
                self.sent_msgs += 1;
                None
            }
            Err(_) => Some(Done::Gone),
        }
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
            Frame::WsSend(WsOutput::Ping(data)) => {
                if self.closing.is_some() {
                    return None;
                }
                if !self
                    .write_frame(OP_PING, data, self.cfg.keepalive_timeout)
                    .await
                {
                    return Some(Done::Disconnect(CLOSE_GOING_AWAY));
                }
                // The ping is the outstanding one now. It spends window like any
                // data, which is flow control and never a charge.
                self.heartbeat.written(data);
                self.owed += u64::try_from(data.len().max(1)).unwrap_or(u64::MAX);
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
                    deadline: Instant::now() + close_wait(*code),
                    by_http: false,
                });
                None
            }
            _ => None,
        }
    }

    /// Charge the bytes the decoder and the held item keep to the budget, and give
    /// back what they no longer keep. `false` when the budget cannot hold them.
    fn sync_budget(&mut self) -> bool {
        let held = self.held.as_ref().map_or(0, Inbound::len);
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

    /// The deadline the loop waits for: the close's wait while a close is out, the
    /// idle clock otherwise.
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
    /// did not take the frame in time. Writing does not reset the idle clock: only
    /// client data, closes and relayed pongs do.
    pub(super) async fn write_frame(
        &mut self,
        opcode: u8,
        payload: &[u8],
        limit: Duration,
    ) -> bool {
        let wire = encode_frame(opcode, payload, None);
        tokio::select! {
            result = timeout(limit, self.io.write_all(&wire)) => matches!(result, Ok(Ok(()))),
            () = self.stream.aborted() => false,
        }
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
