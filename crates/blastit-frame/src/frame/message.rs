use crate::ctl::Ctl;
use crate::error::FrameError;
use crate::wire::{Reader, Sink, len_u16};

use super::codes::{DoneOutcome, Scheme, TypeCode};
use super::head::{ReqHead, RequestCost, RespHead};
use super::websocket::{
    Recv, WsMessage, WsOutput, check_accept_headers, check_close_code, check_subprotocol,
    read_recv, read_send, write_message, write_pong, write_send,
};

/// One frame: its kind and its fields.
///
/// The stream a frame belongs to is carried by the frame's `id`, not by the
/// frame itself (see [`crate::Decoder::next_frame`] and [`crate::encode`]).
#[derive(Clone, PartialEq, Eq)]
pub enum Frame {
    /// A request head; starts a new stream.
    ReqHead(ReqHead),
    /// A chunk of the request body.
    ReqBody(Vec<u8>),
    /// The request body is complete.
    ReqEnd,
    /// The client went away.
    Cancel,
    /// A response head.
    RespHead(RespHead),
    /// A chunk of the response body.
    RespBody(Vec<u8>),
    /// The response is complete.
    RespEnd,
    /// The response is complete, and the view reports what the request cost it
    /// (D5).
    ///
    /// The same frame kind as [`Frame::RespEnd`] in its second wire form: a
    /// view that measured the request sends this, one that has nothing to
    /// report sends `RESP_END`. The scheduler accepts both. The report is
    /// **untrusted** — a view process is sandboxed and may be compromised — so
    /// [`RequestCost::wall_ns`] is never debited, and [`RequestCost::cpu_ns`]
    /// is the request's total CPU: the close debits it, capped at the wall time
    /// the scheduler observed, less what the `COST` frames already debited.
    RespEndCost {
        /// What the request cost the view process.
        cost: RequestCost,
    },
    /// The CPU the view spent since its previous send (`COST`, ADR-0018).
    ///
    /// Sent before each `RESP_HEAD`, `RESP_BODY`, `RESP_END` and `RESP_ABORT`,
    /// and never on its own. The scheduler debits the flow by this much at that
    /// moment and never forwards the frame. It is **untrusted**: the scheduler
    /// debits at most the wall time the stream has been in flight, less what it
    /// already debited.
    Cost {
        /// `CLOCK_THREAD_CPUTIME_ID` since the previous send, in nanoseconds.
        cpu_ns: u64,
    },
    /// The response failed after its head was sent.
    RespAbort {
        /// Human-readable reason, for logs.
        reason: String,
    },
    /// The worker thread released the stream's worker slot.
    Done {
        /// How the request ended.
        outcome: DoneOutcome,
    },
    /// A freshly forked view is ready (`view.chan`, id 0).
    Ready,
    /// Permission to send `bytes` more body bytes on this stream.
    Window {
        /// Bytes of credit granted; never zero on the wire.
        bytes: u32,
    },
    /// A websocket upgrade routed to a view (`WS_CONNECT`): the request's head,
    /// and the subprotocols the client offered, in order.
    WsConnect {
        /// The upgrade request's head, as `REQ_HEAD` carries it.
        head: ReqHead,
        /// The subprotocols offered, each a `string32`.
        subprotocols: Vec<String>,
    },
    /// The view accepts the websocket (`WS_ACCEPT`). `http` writes the `101` and
    /// the `Sec-WebSocket-*` headers itself, so this carries neither.
    WsAccept {
        /// The chosen subprotocol, or empty for none.
        subprotocol: String,
        /// Headers of the `101` answer, as `RESP_HEAD` carries them.
        headers: Vec<(Vec<u8>, Vec<u8>)>,
    },
    /// One inbound message for the view (`WS_RECV`).
    WsRecv(WsMessage),
    /// The client's pong, relayed to the view (`WS_RECV`, kind `4`). It answers a
    /// ping the view sent, and it is never a message: the view's `pong` event.
    WsPong(Vec<u8>),
    /// One outbound message, ping or close from the view (`WS_SEND`).
    WsSend(WsOutput),
    /// The websocket is over (`WS_DISCONNECT`), with the close code that applies.
    WsDisconnect {
        /// A close code RFC 6455 §7.4 allows on the wire.
        code: u16,
    },
    /// The client has its `101`: `http` wrote the accept, and the socket is open
    /// (`WS_OPENED`, `http` to scheduler). Nothing follows the code.
    WsOpened,
    /// The scheduler never dispatched this request, and a reload is replacing it
    /// (`RETRY`, scheduler → http). http re-sends the request to the replacement,
    /// or answers `503` itself when it cannot. `wait_ms` is how much longer the
    /// request may wait, from the scheduler's own queue timeout.
    Retry {
        /// Milliseconds left of the request's queue wait.
        wait_ms: u32,
    },
    /// A `ctl.chan` message; always sent with `id == 0`.
    Ctl(Ctl),
}

impl Frame {
    /// The wire type code of this frame.
    ///
    /// [`TypeCode::from_code`] turns it back into the enum, except for control
    /// messages, which use [`Ctl::type_code`].
    pub const fn code(&self) -> u8 {
        match self {
            Self::ReqHead(_) => TypeCode::ReqHead.code(),
            Self::ReqBody(_) => TypeCode::ReqBody.code(),
            Self::ReqEnd => TypeCode::ReqEnd.code(),
            Self::Cancel => TypeCode::Cancel.code(),
            Self::RespHead(_) => TypeCode::RespHead.code(),
            Self::RespBody(_) => TypeCode::RespBody.code(),
            Self::RespEnd => TypeCode::RespEnd.code(),
            Self::RespAbort { .. } => TypeCode::RespAbort.code(),
            Self::Done { .. } => TypeCode::Done.code(),
            Self::RespEndCost { .. } => TypeCode::RespEndCost.code(),
            Self::Cost { .. } => TypeCode::Cost.code(),
            Self::Ready => TypeCode::Ready.code(),
            Self::Window { .. } => TypeCode::Window.code(),
            Self::Retry { .. } => TypeCode::Retry.code(),
            Self::WsConnect { .. } => TypeCode::WsConnect.code(),
            Self::WsAccept { .. } => TypeCode::WsAccept.code(),
            Self::WsRecv(_) | Self::WsPong(_) => TypeCode::WsRecv.code(),
            Self::WsSend(_) => TypeCode::WsSend.code(),
            Self::WsDisconnect { .. } => TypeCode::WsDisconnect.code(),
            Self::WsOpened => TypeCode::WsOpened.code(),
            Self::Ctl(msg) => msg.code(),
        }
    }

    /// Whether this frame has no stream and therefore must carry id 0.
    ///
    /// That is every `ctl.chan` message, plus `READY`, which is about the
    /// process rather than a request.
    pub const fn requires_zero_id(&self) -> bool {
        matches!(self, Self::Ctl(_) | Self::Ready)
    }

    /// Encode this frame's payload into `out`, without any header.
    ///
    /// The header needs the payload length, which is why the encoder runs this
    /// twice: once against a counting sink and once against the real buffer.
    /// Validation lives here too, so an invalid frame is refused before a byte
    /// of it is written.
    pub(crate) fn write_payload(&self, sink: &mut impl Sink) -> Result<(), FrameError> {
        match self {
            Self::ReqHead(head) => write_req_head(sink, head),
            Self::ReqBody(body) | Self::RespBody(body) => {
                sink.put_raw(body);
                Ok(())
            }
            Self::RespHead(head) => {
                head.validated()?;
                sink.put_u16(head.status);
                sink.put_bytes32(&head.reason, "reason")?;
                write_headers(sink, &head.headers)
            }
            Self::RespAbort { reason } => sink.put_str32(reason, "reason"),
            Self::Done { outcome } => {
                sink.put_u8(outcome.code());
                Ok(())
            }
            Self::RespEndCost { cost } => {
                sink.put_u64(cost.wall_ns);
                match cost.cpu_ns {
                    Some(cpu_ns) => {
                        sink.put_u8(1);
                        sink.put_u64(cpu_ns);
                    }
                    None => sink.put_u8(0),
                }
                Ok(())
            }
            Self::Cost { cpu_ns } => {
                sink.put_u64(*cpu_ns);
                Ok(())
            }
            Self::Window { bytes } => {
                if *bytes == 0 {
                    return Err(FrameError::OutOfRange {
                        field: "bytes",
                        detail: "a window grants at least one byte",
                    });
                }
                sink.put_u32(*bytes);
                Ok(())
            }
            Self::Retry { wait_ms } => {
                sink.put_u32(*wait_ms);
                Ok(())
            }
            Self::WsConnect { head, subprotocols } => {
                write_req_head(sink, head)?;
                write_subprotocols(sink, subprotocols)
            }
            Self::WsAccept {
                subprotocol,
                headers,
            } => {
                check_subprotocol(subprotocol)?;
                check_accept_headers(headers)?;
                sink.put_str32(subprotocol, "subprotocol")?;
                write_headers(sink, headers)
            }
            Self::WsRecv(message) => write_message(sink, message),
            Self::WsPong(data) => write_pong(sink, data),
            Self::WsSend(output) => write_send(sink, output),
            Self::WsDisconnect { code } => {
                check_close_code(*code)?;
                sink.put_u16(*code);
                Ok(())
            }
            Self::ReqEnd | Self::Cancel | Self::RespEnd | Self::Ready | Self::WsOpened => Ok(()),
            Self::Ctl(msg) => msg.write_payload(sink),
        }
    }

    /// Reject a frame without a stream that is not addressed to id 0.
    pub(crate) fn check_id(&self, id: u32) -> Result<(), FrameError> {
        if id == 0 || !self.requires_zero_id() {
            Ok(())
        } else {
            Err(FrameError::IdNotZero { id })
        }
    }

    /// Decode a payload of the given type code.
    pub(crate) fn decode(ty: u8, payload: &[u8]) -> Result<Self, FrameError> {
        let code = TypeCode::from_code(ty)?;
        let mut reader = Reader::new(code.name(), payload);
        let frame = match code {
            TypeCode::ReqHead => Self::ReqHead(read_req_head(&mut reader)?),
            TypeCode::ReqBody => Self::ReqBody(reader.take_rest().to_vec()),
            TypeCode::ReqEnd => Self::ReqEnd,
            TypeCode::Cancel => Self::Cancel,
            TypeCode::RespHead => {
                let head = RespHead {
                    status: reader.u16("status")?,
                    reason: reader.bytes32("reason")?.to_vec(),
                    headers: read_headers(&mut reader)?,
                };
                head.validated()?;
                Self::RespHead(head)
            }
            TypeCode::RespBody => Self::RespBody(reader.take_rest().to_vec()),
            TypeCode::RespEnd => Self::RespEnd,
            TypeCode::RespAbort => Self::RespAbort {
                reason: reader.string32("reason")?.to_owned(),
            },
            TypeCode::Done => Self::Done {
                outcome: DoneOutcome::from_code(reader.u8("outcome")?)?,
            },
            TypeCode::RespEndCost => Self::RespEndCost {
                cost: RequestCost {
                    wall_ns: reader.u64("cost_ns")?,
                    cpu_ns: match reader.u8("cpu_present")? {
                        0 => None,
                        1 => Some(reader.u64("cpu_ns")?),
                        other => {
                            return Err(FrameError::BadEnum {
                                field: "cpu_present",
                                value: u64::from(other),
                            });
                        }
                    },
                },
            },
            TypeCode::Cost => Self::Cost {
                cpu_ns: reader.u64("cpu_ns")?,
            },
            TypeCode::WsConnect => Self::WsConnect {
                head: read_req_head(&mut reader)?,
                subprotocols: read_subprotocols(&mut reader)?,
            },
            TypeCode::WsAccept => {
                let subprotocol = reader.string32("subprotocol")?;
                check_subprotocol(subprotocol)?;
                let subprotocol = subprotocol.to_owned();
                let headers = read_headers(&mut reader)?;
                check_accept_headers(&headers)?;
                Self::WsAccept {
                    subprotocol,
                    headers,
                }
            }
            TypeCode::WsRecv => match read_recv(&mut reader)? {
                Recv::Message(message) => Self::WsRecv(message),
                Recv::Pong(data) => Self::WsPong(data),
            },
            TypeCode::WsSend => Self::WsSend(read_send(&mut reader)?),
            TypeCode::WsDisconnect => {
                let code = reader.u16("code")?;
                check_close_code(code)?;
                Self::WsDisconnect { code }
            }
            TypeCode::Ready => Self::Ready,
            TypeCode::WsOpened => Self::WsOpened,
            TypeCode::Window => {
                let bytes = reader.u32("bytes")?;
                if bytes == 0 {
                    return Err(FrameError::OutOfRange {
                        field: "bytes",
                        detail: "a window grants at least one byte",
                    });
                }
                Self::Window { bytes }
            }
            TypeCode::Retry => Self::Retry {
                wait_ms: reader.u32("wait_ms")?,
            },
            TypeCode::Spawn
            | TypeCode::Spawned
            | TypeCode::Retire
            | TypeCode::Exited
            | TypeCode::Drain
            | TypeCode::Reload
            | TypeCode::ReloadDrain
            | TypeCode::DevError
            | TypeCode::DevOk => Self::Ctl(Ctl::decode(code, &mut reader)?),
        };
        reader.finish()?;
        Ok(frame)
    }

    /// Decode a payload the caller already owns.
    ///
    /// Body frames take the buffer as it is, so the streaming path never has to
    /// copy a body twice: once out of the read buffer, and again out of a
    /// [`crate::RawFrame`].
    pub(crate) fn decode_owned(ty: u8, payload: Vec<u8>) -> Result<Self, FrameError> {
        match TypeCode::from_code(ty)? {
            TypeCode::ReqBody => Ok(Self::ReqBody(payload)),
            TypeCode::RespBody => Ok(Self::RespBody(payload)),
            _ => Self::decode(ty, &payload),
        }
    }
}

/// A header name/value pair as it travels on the wire: bytes, not text.
type Headers = Vec<(Vec<u8>, Vec<u8>)>;

/// Write a `u16` count followed by name/value pairs.
fn write_headers(sink: &mut impl Sink, headers: &[(Vec<u8>, Vec<u8>)]) -> Result<(), FrameError> {
    sink.put_u16(len_u16(headers.len(), "header_count")?);
    for (name, value) in headers {
        sink.put_bytes32(name, "header name")?;
        sink.put_bytes32(value, "header value")?;
    }
    Ok(())
}

fn read_headers(reader: &mut Reader<'_>) -> Result<Headers, FrameError> {
    let count = reader.u16("header_count")? as usize;
    // Each entry needs at least two `u32` lengths, so a lying count cannot make
    // this allocate more than the payload could possibly hold.
    let mut headers = Vec::with_capacity(count.min(reader.remaining() / 8));
    for _ in 0..count {
        let name = reader.bytes32("header name")?.to_vec();
        let value = reader.bytes32("header value")?.to_vec();
        headers.push((name, value));
    }
    Ok(headers)
}

/// Write a `REQ_HEAD` payload, which `WS_CONNECT` shares.
fn write_req_head(sink: &mut impl Sink, head: &ReqHead) -> Result<(), FrameError> {
    sink.put_bytes32(&head.method, "method")?;
    sink.put_bytes32(&head.target, "target")?;
    write_headers(sink, &head.headers)?;
    sink.put_str32(&head.remote_addr, "remote_addr")?;
    sink.put_u8(head.scheme.code());
    sink.put_str32(&head.server_name, "server_name")?;
    sink.put_u16(head.server_port);
    sink.put_str32(&head.peer_addr, "peer_addr")?;
    Ok(())
}

/// Read a `REQ_HEAD` payload's fields, which `WS_CONNECT` shares.
fn read_req_head(reader: &mut Reader<'_>) -> Result<ReqHead, FrameError> {
    Ok(ReqHead {
        method: reader.bytes32("method")?.to_vec(),
        target: reader.bytes32("target")?.to_vec(),
        headers: read_headers(reader)?,
        remote_addr: reader.string32("remote_addr")?.to_owned(),
        scheme: Scheme::from_code(reader.u8("scheme")?)?,
        server_name: reader.string32("server_name")?.to_owned(),
        server_port: reader.u16("server_port")?,
        peer_addr: reader.string32("peer_addr")?.to_owned(),
    })
}

/// Write the offered subprotocols: a `u16` count of `string32`.
fn write_subprotocols(sink: &mut impl Sink, subprotocols: &[String]) -> Result<(), FrameError> {
    sink.put_u16(len_u16(subprotocols.len(), "subprotocol_count")?);
    for subprotocol in subprotocols {
        check_subprotocol(subprotocol)?;
        sink.put_str32(subprotocol, "subprotocol")?;
    }
    Ok(())
}

fn read_subprotocols(reader: &mut Reader<'_>) -> Result<Vec<String>, FrameError> {
    let count = usize::from(reader.u16("subprotocol_count")?);
    // Each entry needs at least its `u32` length, so a lying count cannot make
    // this allocate more than the payload could hold.
    let mut subprotocols = Vec::with_capacity(count.min(reader.remaining() / 4));
    for _ in 0..count {
        let subprotocol = reader.string32("subprotocol")?;
        check_subprotocol(subprotocol)?;
        subprotocols.push(subprotocol.to_owned());
    }
    Ok(subprotocols)
}
