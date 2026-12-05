//! The stream registry: the state the channel's two tasks and every open
//! stream share, and the id allocator that keys it.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard};

use blastit_frame::{Frame, Limits, WsMessage, WsOutput};
use tokio::sync::{mpsc, watch};

/// One open stream, as the channel sees it.
pub(super) struct Entry {
    /// Frames on their way to the connection. Unbounded on purpose: the reader
    /// must never wait for a client, and [`Entry::buffered`] is what stops the
    /// queue from growing forever.
    pub(super) sender: mpsc::UnboundedSender<Frame>,
    /// Response bytes queued but not yet handed to the connection.
    pub(super) buffered: usize,
    /// Set when the stream failed and its connection has to stop.
    abort: watch::Sender<bool>,
    /// Request-body credit granted so far, `INITIAL_WINDOW` plus every
    /// `WINDOW` the scheduler has forwarded. Additive: a grant never has to be
    /// remembered separately.
    granted: u64,
    /// Window grants forwarded so far. On a websocket each admitted `WS_RECV` is
    /// granted back once, so this counts admissions.
    pub(super) admitted: u64,
    /// The same number, as the connection sees it.
    credit: watch::Sender<u64>,
}

impl Entry {
    /// How many bytes of `frame` count against the stream's buffer.
    ///
    /// Bodies count in full; a head counts its header names and values, which
    /// is what would reach the client. End markers count nothing.
    pub(super) fn weight(frame: &Frame) -> usize {
        match frame {
            Frame::RespBody(body) => body.len(),
            Frame::RespHead(head) => head
                .headers
                .iter()
                .map(|(name, value)| name.len() + value.len())
                .sum(),
            // A websocket message counts in full, as a body does; the accept's
            // headers count as a head's do.
            Frame::WsSend(WsOutput::Message(WsMessage::Text(text))) => text.len(),
            Frame::WsSend(WsOutput::Message(WsMessage::Bytes(bytes))) => bytes.len(),
            Frame::WsAccept { headers, .. } => headers
                .iter()
                .map(|(name, value)| name.len() + value.len())
                .sum(),
            _ => 0,
        }
    }
}

/// State shared by the two channel tasks and every open stream.
pub(super) struct Shared {
    pub(super) limits: Limits,
    pub(super) out: mpsc::Sender<(u32, Frame)>,
    pub(super) cancels: mpsc::UnboundedSender<(u32, Frame)>,
    pub(super) streams: Mutex<HashMap<u32, Entry>>,
    pub(super) alive: watch::Sender<bool>,
    pub(super) next_id: AtomicU32,
    pub(super) stream_buffer_bytes: usize,
}

impl Shared {
    /// The streams map, without ever panicking on a poisoned lock.
    pub(super) fn streams(&self) -> MutexGuard<'_, HashMap<u32, Entry>> {
        self.streams
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// Whether `http.chan` is still usable.
    pub(super) fn is_alive(&self) -> bool {
        *self.alive.borrow()
    }

    /// Mark the channel as gone and wake everyone waiting on it.
    ///
    /// Dropping the per-stream senders is what makes a connection blocked in
    /// [`Stream::recv`](super::Stream::recv) come back with `None` instead of waiting for a response
    /// that can no longer arrive.
    pub(super) fn close(&self) {
        self.streams().clear();
        // `send` would fail when nobody happens to be watching, and a later
        // caller has to see `false` all the same.
        self.alive.send_replace(false);
    }

    /// Give out a stream id that is not in flight.
    ///
    /// Ids start at one (zero is reserved for `READY` and `ctl.chan`) and wrap
    /// through the whole `u32` range. At most as many candidates as there are
    /// live streams, plus one, are ever tried: that is enough to find a free id
    /// whenever one exists, so a full table is discovered at once instead of
    /// after four billion tries. `None` means every id is in flight.
    pub(super) fn allocate(
        &self,
        sender: mpsc::UnboundedSender<Frame>,
        abort: watch::Sender<bool>,
        credit: watch::Sender<u64>,
    ) -> Option<u32> {
        let mut streams = self.streams();
        let attempts = streams.len() + 1;
        let id = next_stream_id(&self.next_id, attempts, |id| streams.contains_key(&id))?;
        streams.insert(
            id,
            Entry {
                sender,
                buffered: 0,
                abort,
                granted: u64::from(blastit_frame::INITIAL_WINDOW),
                admitted: 0,
                credit,
            },
        );
        Some(id)
    }

    /// Fail one stream: tell the scheduler, and stop the connection.
    ///
    /// Runs from the reader task, so it never awaits. The abort flag is set
    /// before the stream is unregistered, so a connection that is dequeuing a
    /// frame right now cannot miss it.
    pub(super) fn fail_stream(&self, id: u32) {
        let abort = self.streams().get(&id).map(|entry| entry.abort.clone());
        let Some(abort) = abort else {
            return;
        };
        let _ = abort.send(true);
        self.streams().remove(&id);
        // Prompt: a cancel goes out even while the writer is busy.
        let _ = self.cancels.send((id, Frame::Cancel));
    }

    /// Add request-body credit to one stream.
    ///
    /// Runs from the reader task, so it never awaits: the connection is woken
    /// through the watch it is already waiting on.
    pub(super) fn grant_credit(&self, id: u32, bytes: u32) {
        let mut streams = self.streams();
        let Some(entry) = streams.get_mut(&id) else {
            // Unknown or already finished stream: a late grant, dropped.
            return;
        };
        entry.granted = entry.granted.saturating_add(u64::from(bytes));
        entry.admitted += 1;
        entry.credit.send_replace(entry.granted);
    }
}

/// The first free stream id among `attempts` candidates, or `None`.
///
/// Each candidate is skipped when it is zero or already taken; the counter
/// wraps, so the whole `u32` range is reachable.
fn next_stream_id(next: &AtomicU32, attempts: usize, taken: impl Fn(u32) -> bool) -> Option<u32> {
    for _ in 0..attempts {
        let id = next.fetch_add(1, Ordering::Relaxed);
        if id != 0 && !taken(id) {
            return Some(id);
        }
    }
    None
}
