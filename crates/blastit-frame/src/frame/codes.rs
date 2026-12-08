use crate::error::FrameError;

/// Which kind of frame a payload belongs to.
///
/// The discriminant *is* the wire type code; [`TypeCode::code`] and
/// [`TypeCode::from_code`] convert in both directions. Codes `0x01`–`0x0A` are
/// the request/response family shared by `http.chan` and `view.chan`; codes
/// `0x40`–`0x48` are the `ctl.chan` messages. The two ranges are disjoint on
/// purpose, so a frame forwarded between channels can never be mistaken for a
/// control message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum TypeCode {
    /// Request head: method, target, headers and connection facts.
    ReqHead = 0x01,
    /// A chunk of the request body.
    ReqBody = 0x02,
    /// The request body is complete.
    ReqEnd = 0x03,
    /// The client went away; the worker may stop.
    Cancel = 0x04,
    /// Response head: status, reason and headers.
    RespHead = 0x05,
    /// A chunk of the response body.
    RespBody = 0x06,
    /// The response is complete.
    RespEnd = 0x07,
    /// The response failed after the head was sent.
    RespAbort = 0x08,
    /// The request's worker slot is released.
    Done = 0x09,
    /// The response is complete, with what the request cost the view process.
    ///
    /// The same frame kind as [`TypeCode::RespEnd`], with the cost the view
    /// measured attached: see [`Frame::RespEndCost`](crate::frame::Frame::RespEndCost).
    RespEndCost = 0x0C,
    /// CPU the view spent since its previous send, sent before that send.
    Cost = 0x0D,
    /// A newly forked view is ready to serve (`view.chan`).
    Ready = 0x0A,
    /// Flow-control credit for one stream's body.
    Window = 0x0B,
    /// A websocket upgrade routed to a view: the request head and the offered
    /// subprotocols (`view.chan`, ADR-0018 point 8).
    WsConnect = 0x0E,
    /// The view accepts the websocket, with its subprotocol and headers.
    WsAccept = 0x0F,
    /// One inbound websocket message, for the view.
    WsRecv = 0x10,
    /// One outbound websocket message or close, from the view.
    WsSend = 0x11,
    /// The websocket is over, with the close code the scheduler settled on.
    WsDisconnect = 0x12,
    /// A request the scheduler never dispatched is handed back: http re-sends it
    /// to the replacement scheduler, or answers `503` itself.
    Retry = 0x13,
    /// The client has its `101`: `http` wrote the view's accept, and the socket
    /// is open (`http.chan`, ADR-0018 point 8). No payload.
    WsOpened = 0x14,
    /// Ask init to fork a view process.
    Spawn = 0x40,
    /// Answer to `Spawn`, carrying the new pid.
    Spawned = 0x41,
    /// Ask init to retire a view process.
    Retire = 0x42,
    /// A view process exited.
    Exited = 0x43,
    /// Finish in-flight work and stop spawning.
    Drain = 0x44,
    /// Reload every view process: retire the idle ones, stale the busy ones.
    Reload = 0x45,
    /// Finish in-flight work for a reload, and hand the queue back: the
    /// replacement scheduler serves what was never dispatched.
    ReloadDrain = 0x46,
    /// The save did not load: the scheduler answers requests for a view `500`
    /// with this detail until a [`TypeCode::DevOk`] (#643). An empty detail is a
    /// plain `500` with no detail.
    DevError = 0x47,
    /// The save loads again: the scheduler serves the app again (#643).
    DevOk = 0x48,
}

impl TypeCode {
    /// The wire code of this frame kind.
    pub const fn code(self) -> u8 {
        self as u8
    }

    /// Look up a type code.
    ///
    /// # Errors
    ///
    /// [`FrameError::UnknownType`] for any code this crate does not define.
    pub const fn from_code(code: u8) -> Result<Self, FrameError> {
        match code {
            0x01 => Ok(Self::ReqHead),
            0x02 => Ok(Self::ReqBody),
            0x03 => Ok(Self::ReqEnd),
            0x04 => Ok(Self::Cancel),
            0x05 => Ok(Self::RespHead),
            0x06 => Ok(Self::RespBody),
            0x07 => Ok(Self::RespEnd),
            0x08 => Ok(Self::RespAbort),
            0x09 => Ok(Self::Done),
            0x0A => Ok(Self::Ready),
            0x0B => Ok(Self::Window),
            0x0C => Ok(Self::RespEndCost),
            0x0D => Ok(Self::Cost),
            0x0E => Ok(Self::WsConnect),
            0x0F => Ok(Self::WsAccept),
            0x10 => Ok(Self::WsRecv),
            0x11 => Ok(Self::WsSend),
            0x12 => Ok(Self::WsDisconnect),
            0x13 => Ok(Self::Retry),
            0x14 => Ok(Self::WsOpened),
            0x40 => Ok(Self::Spawn),
            0x41 => Ok(Self::Spawned),
            0x42 => Ok(Self::Retire),
            0x43 => Ok(Self::Exited),
            0x44 => Ok(Self::Drain),
            0x45 => Ok(Self::Reload),
            0x46 => Ok(Self::ReloadDrain),
            0x47 => Ok(Self::DevError),
            0x48 => Ok(Self::DevOk),
            _ => Err(FrameError::UnknownType { ty: code }),
        }
    }

    /// Whether this kind belongs to the `ctl.chan` range.
    ///
    /// `ctl.chan` frames always carry `id == 0`; encoding or decoding one with
    /// another id is [`FrameError::IdNotZero`].
    pub const fn is_ctl(self) -> bool {
        matches!(
            self,
            Self::Spawn
                | Self::Spawned
                | Self::Retire
                | Self::Exited
                | Self::Drain
                | Self::Reload
                | Self::ReloadDrain
                | Self::DevError
                | Self::DevOk
        )
    }

    /// Whether this kind has no stream and therefore must use id 0.
    ///
    /// That is every `ctl.chan` message, plus `READY`, which describes the
    /// process rather than a request.
    pub const fn requires_zero_id(self) -> bool {
        self.is_ctl() || matches!(self, Self::Ready)
    }

    /// The frame's name as it appears in ARCHITECTURE.md §3.1.
    pub const fn name(self) -> &'static str {
        match self {
            Self::ReqHead => "REQ_HEAD",
            Self::ReqBody => "REQ_BODY",
            Self::ReqEnd => "REQ_END",
            Self::Cancel => "CANCEL",
            Self::RespHead => "RESP_HEAD",
            Self::RespBody => "RESP_BODY",
            Self::RespEnd => "RESP_END",
            Self::RespAbort => "RESP_ABORT",
            Self::Done => "DONE",
            Self::RespEndCost => "RESP_END_COST",
            Self::Cost => "COST",
            Self::Ready => "READY",
            Self::Window => "WINDOW",
            Self::WsConnect => "WS_CONNECT",
            Self::WsAccept => "WS_ACCEPT",
            Self::WsRecv => "WS_RECV",
            Self::WsSend => "WS_SEND",
            Self::WsDisconnect => "WS_DISCONNECT",
            Self::Spawn => "SPAWN",
            Self::Spawned => "SPAWNED",
            Self::Retire => "RETIRE",
            Self::Exited => "EXITED",
            Self::Drain => "DRAIN",
            Self::Reload => "RELOAD",
            Self::ReloadDrain => "RELOAD_DRAIN",
            Self::DevError => "DEV_ERROR",
            Self::DevOk => "DEV_OK",
            Self::Retry => "RETRY",
            Self::WsOpened => "WS_OPENED",
        }
    }
}

/// The scheme the client used, as far as the load balancer tells us.
///
/// Wire value `0` is `Http`, `1` is `Https`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scheme {
    /// Plain HTTP.
    #[default]
    Http,
    /// HTTPS, terminated upstream by the load balancer.
    Https,
}

impl Scheme {
    /// The wire value of this scheme.
    pub const fn code(self) -> u8 {
        match self {
            Self::Http => 0,
            Self::Https => 1,
        }
    }

    /// Look up a scheme.
    ///
    /// # Errors
    ///
    /// [`FrameError::BadEnum`] for any value other than `0` or `1`.
    pub const fn from_code(value: u8) -> Result<Self, FrameError> {
        match value {
            0 => Ok(Self::Http),
            1 => Ok(Self::Https),
            other => Err(FrameError::BadEnum {
                field: "scheme",
                value: other as u64,
            }),
        }
    }
}

/// How a request's worker thread finished, carried by [`Frame::Done`](crate::frame::Frame::Done).
///
/// It tells the scheduler whether the slot may be reused, what to log, and
/// whether the handler **returned** (`Completed`), so a `5xx`
/// it answered itself is an answer the app produced, or **bailed**
/// (`Bailed`: a contained `exit()`/`die()`/fatal that the SAPI shim trapped),
/// which is the one thing the scheduler bills as `R19`'s crash. The response
/// itself was already streamed to the client, which is why the status alone
/// cannot say this: a `500` an app answers and a `500` a dying handler leaves
/// behind look identical on `RESP_HEAD`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DoneOutcome {
    /// The response was written out in full.
    #[default]
    Completed,
    /// The response was abandoned, usually because the client disconnected.
    Aborted,
    /// The WSGI callable raised.
    Errored,
    /// The handler bailed out — `exit()`, `die()`, or a fatal — and the shim
    /// contained it (`zend_bailout` was trapped), so the thread finished
    /// without returning.
    ///
    /// Not the same fact as [`Completed`](Self::Completed): an app that answers
    /// `http_response_code(500)` (or a framework's own `500`) returned, and its
    /// request is an ordinary completion. Not [`Errored`](Self::Errored)
    /// either: that is the runtime's own failure, not the handler's.
    Bailed,
}

impl DoneOutcome {
    /// The wire value of this outcome.
    pub const fn code(self) -> u8 {
        match self {
            Self::Completed => 0,
            Self::Aborted => 1,
            Self::Errored => 2,
            Self::Bailed => 3,
        }
    }

    /// Look up an outcome.
    ///
    /// # Errors
    ///
    /// [`FrameError::BadEnum`] for any value other than `0`, `1`, `2` or `3`.
    pub const fn from_code(value: u8) -> Result<Self, FrameError> {
        match value {
            0 => Ok(Self::Completed),
            1 => Ok(Self::Aborted),
            2 => Ok(Self::Errored),
            3 => Ok(Self::Bailed),
            other => Err(FrameError::BadEnum {
                field: "outcome",
                value: other as u64,
            }),
        }
    }
}
