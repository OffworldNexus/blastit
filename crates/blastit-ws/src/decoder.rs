//! The sans-IO decoder: bytes in, one [`Event`] at a time out.

use std::fmt;

use crate::cause::{Cause, Error};
use crate::close::close_event;
use crate::event::Event;
use crate::header::{Header, Opcode, read_header, unmask};
use crate::limits::Limits;

/// The longest control frame payload (RFC 6455 §5.5).
const MAX_CONTROL_PAYLOAD: u64 = 125;

/// Consumed bytes below this mark stay in the buffer. Above it, the buffer is
/// compacted once the read cursor passes halfway, the policy `blastit-frame`'s
/// decoder uses: each byte is moved at most once, so reading is linear.
const COMPACT_THRESHOLD: usize = 4096;

/// Whose frames a [`Decoder`] reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// A server's frames, which are unmasked. This is the restricted profile the Node
    /// view's `ws` peer needs: a ping, a continuation or a fragmented message is
    /// refused with `1003`, since the view never sends one.
    Server,
    /// A client's frames, which are masked. They are read in full: fragments
    /// reassemble, and a ping is an event.
    Client,
}

/// Reads frames from the bytes pushed into it.
///
/// The decoder does no reads or writes. Feed it bytes with [`Decoder::push`] in any
/// chunking, and call [`Decoder::next_event`] until it returns `None`: the events are
/// the same whether the bytes came one at a time or all at once.
///
/// Memory is bounded by the limit. A frame's length is checked when its header is
/// read, before its payload is buffered, and a consumed frame is dropped without
/// moving the bytes after it more than once.
pub struct Decoder {
    role: Role,
    limits: Limits,
    /// Bytes read off the wire. The first `start` of them are consumed.
    buffer: Vec<u8>,
    start: usize,
    message: Option<Partial>,
    failed: Option<Error>,
}

/// A fragmented message whose last fragment has not arrived.
struct Partial {
    binary: bool,
    data: Vec<u8>,
    /// How many bytes of `data` are checked as complete UTF-8 characters (text only).
    checked: usize,
}

/// What one frame left the decoder with.
enum Progress {
    Event(Event),
    Consumed,
    Incomplete,
}

impl Decoder {
    /// A decoder for `role`'s frames, whose messages carry at most `limits`' payload.
    #[must_use]
    pub const fn new(role: Role, limits: Limits) -> Self {
        Self {
            role,
            limits,
            buffer: Vec::new(),
            start: 0,
            message: None,
            failed: None,
        }
    }

    /// Appends bytes read off the wire. Once the decoder has failed, bytes are
    /// discarded.
    pub fn push(&mut self, bytes: &[u8]) {
        if self.failed.is_none() {
            self.buffer.extend_from_slice(bytes);
        }
    }

    /// The bytes pushed and not yet read: a partial frame the decoder holds back, and
    /// nothing once every frame pushed has been read.
    #[must_use]
    pub fn buffered(&self) -> usize {
        self.unread().len()
    }

    /// Every byte the decoder holds: [`Decoder::buffered`] plus the payload of a
    /// fragmented message whose last fragment has not arrived. This is what a
    /// caller charges against its buffer budget.
    #[must_use]
    pub fn retained(&self) -> usize {
        self.buffered()
            + self
                .message
                .as_ref()
                .map_or(0, |partial| partial.data.len())
    }

    /// The next complete event, or `None` while the next frame is incomplete.
    ///
    /// A fragment is consumed without an event, and the next frame is read in the same
    /// call.
    ///
    /// # Errors
    ///
    /// The refusal of the first frame that breaks the protocol or the profile. The
    /// decoder then stays failed: every later call returns the same error.
    pub fn next_event(&mut self) -> Result<Option<Event>, Error> {
        if let Some(err) = self.failed {
            return Err(err);
        }
        loop {
            match self.step() {
                Ok(Progress::Event(event)) => return Ok(Some(event)),
                Ok(Progress::Consumed) => {}
                Ok(Progress::Incomplete) => return Ok(None),
                Err(err) => {
                    self.failed = Some(err);
                    self.buffer.clear();
                    self.start = 0;
                    self.message = None;
                    return Err(err);
                }
            }
        }
    }

    /// The bytes not yet consumed.
    fn unread(&self) -> &[u8] {
        self.buffer.get(self.start..).unwrap_or(&[])
    }

    /// Reads one frame off the front of the unread bytes.
    fn step(&mut self) -> Result<Progress, Error> {
        let Some(header) = read_header(self.unread(), self.role).map_err(refused)? else {
            return Ok(Progress::Incomplete);
        };
        let len = self.admit(&header)?;
        let end = header.size.checked_add(len).ok_or(Error::TooLarge {
            declared: header.len,
            limit: self.limits.max_message(),
        })?;
        let payload = match self.unread().get(header.size..end) {
            Some(raw) => unmask(raw, header.mask),
            None => return Ok(Progress::Incomplete),
        };
        self.consume(end);
        self.deliver(&header, payload)
    }

    /// Marks `read` more bytes consumed, and compacts the buffer once the consumed
    /// prefix is at least half of it.
    fn consume(&mut self, read: usize) {
        self.start = self.start.saturating_add(read);
        if self.start >= self.buffer.len() {
            self.buffer.clear();
            self.start = 0;
        } else if self.start >= COMPACT_THRESHOLD
            && self.start.saturating_mul(2) >= self.buffer.len()
        {
            self.buffer.drain(..self.start);
            self.start = 0;
        }
    }

    /// Refuses a frame the profile or the limit does not admit, before its payload has
    /// arrived. Returns the payload length of an admitted frame.
    fn admit(&self, header: &Header) -> Result<usize, Error> {
        let limit = self.limits.max_message();
        match header.opcode {
            Opcode::Continuation => {
                if self.role == Role::Server {
                    return Err(refused(Cause::Continuation));
                }
                let Some(message) = &self.message else {
                    return Err(refused(Cause::ContinuationWithoutStart));
                };
                fits(header, message.data.len(), limit)
            }
            Opcode::Text | Opcode::Binary => {
                if self.role == Role::Server && !header.fin {
                    return Err(refused(Cause::Fragmented));
                }
                if self.message.is_some() {
                    return Err(refused(Cause::MessageStartedInside));
                }
                fits(header, 0, limit)
            }
            Opcode::Ping if self.role == Role::Server => Err(refused(Cause::Ping)),
            Opcode::Ping | Opcode::Close | Opcode::Pong => {
                if !header.fin {
                    return Err(refused(Cause::ControlFragmented));
                }
                if header.len > MAX_CONTROL_PAYLOAD {
                    return Err(refused(Cause::ControlTooLong));
                }
                fits(header, 0, limit)
            }
        }
    }

    /// Turns an admitted frame into what it carries.
    fn deliver(&mut self, header: &Header, mut payload: Vec<u8>) -> Result<Progress, Error> {
        match header.opcode {
            Opcode::Continuation => {
                let mut message = self
                    .message
                    .take()
                    .ok_or(refused(Cause::ContinuationWithoutStart))?;
                message.data.append(&mut payload);
                self.finish(message, header.fin)
            }
            Opcode::Text | Opcode::Binary => {
                let binary = header.opcode == Opcode::Binary;
                let message = Partial {
                    binary,
                    data: payload,
                    checked: 0,
                };
                self.finish(message, header.fin)
            }
            Opcode::Close => close_event(&payload).map(Progress::Event),
            Opcode::Ping => Ok(Progress::Event(Event::Ping(payload))),
            Opcode::Pong => Ok(Progress::Event(Event::Pong(payload))),
        }
    }

    /// Completes `message` when `fin` is set, and keeps it for its next fragment
    /// otherwise. Text is checked as it arrives, so a bad byte ends the stream at the
    /// fragment that carries it.
    fn finish(&mut self, mut message: Partial, fin: bool) -> Result<Progress, Error> {
        if !message.binary {
            let fresh = message.data.get(message.checked..).unwrap_or(&[]);
            message.checked += complete_utf8(fresh)?;
        }
        if !fin {
            self.message = Some(message);
            return Ok(Progress::Consumed);
        }
        if message.binary {
            return Ok(Progress::Event(Event::Binary(message.data)));
        }
        String::from_utf8(message.data)
            .map(|text| Progress::Event(Event::Text(text)))
            .map_err(|_| refused(Cause::InvalidUtf8Text))
    }
}

/// A refusal of `cause`.
const fn refused(cause: Cause) -> Error {
    Error::Refused(cause)
}

/// The payload length of `header`, once `so_far` bytes of its message are in, when
/// the message would still fit `limit`.
fn fits(header: &Header, so_far: usize, limit: usize) -> Result<usize, Error> {
    let too_large = Error::TooLarge {
        declared: header
            .len
            .saturating_add(u64::try_from(so_far).unwrap_or(u64::MAX)),
        limit,
    };
    let len = usize::try_from(header.len).map_err(|_| too_large)?;
    match so_far.checked_add(len) {
        Some(total) if total <= limit => Ok(len),
        _ => Err(too_large),
    }
}

/// Checks the UTF-8 of `fresh`, the bytes a fragment just added. Returns how many of
/// them form complete characters: a character the fragment's end cuts waits for the
/// next fragment. A byte no continuation can repair is refused now.
fn complete_utf8(fresh: &[u8]) -> Result<usize, Error> {
    match std::str::from_utf8(fresh) {
        Ok(_) => Ok(fresh.len()),
        Err(err) if err.error_len().is_none() => Ok(err.valid_up_to()),
        Err(_) => Err(refused(Cause::InvalidUtf8Text)),
    }
}

impl fmt::Debug for Decoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Decoder")
            .field("role", &self.role)
            .field("buffered", &self.buffered())
            .field("in_message", &self.message.is_some())
            .field("failed", &self.failed)
            .finish()
    }
}
