//! The channel's two tasks: the writer encodes whatever the connections
//! send, and the reader routes whatever the scheduler sends back.

use std::sync::Arc;

use blastit_frame::{Decoder, Frame};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;

use super::shared::{Entry, Shared};

/// Bytes read from `http.chan` at a time.
const CHANNEL_READ: usize = 64 * 1024;

/// Most frames one batch may carry.
///
/// The writer drains what is already queued into one buffer so a burst leaves
/// in one write, but the batch has to stay small enough that a cancel arriving
/// behind it waits for one batch and no more — otherwise a stream that was
/// given up on would be deferred behind an unbounded run of body frames. This
/// and [`BATCH_BYTES`] stop the drain, whichever is reached first, so the worst
/// case is one frame larger than that cap.
const BATCH_FRAMES: usize = 64;

/// Most bytes one batch may carry; see [`BATCH_FRAMES`].
const BATCH_BYTES: usize = 256 * 1024;

/// Whether a frame belongs to a client-facing stream: a response, a websocket's
/// accept and messages, or a request the scheduler handed back.
fn is_response(frame: &Frame) -> bool {
    matches!(
        frame,
        Frame::RespHead(_)
            | Frame::RespBody(_)
            | Frame::RespEnd
            | Frame::RespAbort { .. }
            | Frame::WsAccept { .. }
            | Frame::WsSend(_)
            | Frame::Retry { .. }
    )
}

/// The next frame for the batch being built, or `None` once the batch is full
/// or both queues are momentarily empty.
///
/// `urgent` is asked first, so a cancel or a window that arrives while the
/// batch is filling takes its place ahead of the request bytes still queued
/// behind it, the same order the biased select gives the batch's first frame.
fn next_batched(
    urgent: &mut mpsc::UnboundedReceiver<(u32, Frame)>,
    outgoing: &mut mpsc::Receiver<(u32, Frame)>,
    frames: usize,
    bytes: usize,
) -> Option<(u32, Frame)> {
    if frames >= BATCH_FRAMES || bytes >= BATCH_BYTES {
        return None;
    }
    if let Ok(frame) = urgent.try_recv() {
        return Some(frame);
    }
    outgoing.try_recv().ok()
}

/// Encode everything the connections send, cancels first.
///
/// The frame the biased select produces starts a batch and everything already
/// queued behind it rides the same buffer, so a burst leaves in one `write_all`
/// instead of one per frame. Cancels and windows are drained first and the
/// batch is capped, so nothing queued when the writer wakes is deferred behind
/// an unbounded run of body bytes.
pub(super) async fn writer_task<W>(
    mut writer: W,
    mut outgoing: mpsc::Receiver<(u32, Frame)>,
    mut urgent: mpsc::UnboundedReceiver<(u32, Frame)>,
    shared: Arc<Shared>,
) where
    W: AsyncWrite + Unpin,
{
    let mut buf: Vec<u8> = Vec::new();
    'batching: loop {
        // `biased` keeps cancels ahead of request bytes: a stream that was
        // given up on should not have to wait behind a body upload. Neither
        // queue can close while this task holds `shared`, so the only way out
        // of the loop is a failed write.
        let next = tokio::select! {
            biased;
            cancel = urgent.recv() => cancel,
            frame = outgoing.recv() => frame,
        };
        let Some((id, frame)) = next else {
            break;
        };
        buf.clear();
        let mut frames = 0;
        let mut next = Some((id, frame));
        while let Some((id, frame)) = next {
            let encoded = match &frame {
                Frame::ReqBody(body) => shared.limits.encode_req_body(id, body, &mut buf),
                other => shared.limits.encode(other, id, &mut buf),
            };
            // A frame that cannot be encoded is a frame this channel can never
            // send; the channel is done for.
            if encoded.is_err() {
                break 'batching;
            }
            frames += 1;
            next = next_batched(&mut urgent, &mut outgoing, frames, buf.len());
        }
        if writer.write_all(&buf).await.is_err() {
            break;
        }
    }
    shared.close();
}

/// Decode whatever arrives and hand each frame to its stream.
///
/// Nothing here waits for a connection: a slow client is stopped by
/// [`Entry::buffered`], not by the reader blocking.
pub(super) async fn reader_task<R>(mut reader: R, shared: Arc<Shared>)
where
    R: AsyncRead + Unpin,
{
    let mut decoder = Decoder::with_capacity(shared.limits, CHANNEL_READ + 4096);
    let mut buf = vec![0u8; CHANNEL_READ];
    loop {
        let read = match reader.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(read) => read,
        };
        decoder.push(&buf[..read]);
        loop {
            match decoder.next_frame() {
                Ok(Some((id, frame))) => dispatch(&shared, id, frame),
                Ok(None) => break,
                // A frame the codec could not read leaves the stream
                // unresynchronisable, so the channel is done for.
                Err(_) => {
                    shared.close();
                    return;
                }
            }
        }
    }
    shared.close();
}

/// Route one frame from the scheduler to the connection that owns its stream.
fn dispatch(shared: &Shared, id: u32, frame: Frame) {
    // Id 0 carries `READY` and `ctl.chan` traffic, neither of which is ours.
    if id == 0 {
        return;
    }
    // A window is request-body credit, not a response frame: it wakes the
    // connection through the watch instead of the queue, so it can never be
    // mistaken for a body.
    if let Frame::Window { bytes } = frame {
        shared.grant_credit(id, bytes);
        return;
    }
    if !is_response(&frame) {
        return;
    }
    let weight = Entry::weight(&frame);
    let mut streams = shared.streams();
    let Some(entry) = streams.get_mut(&id) else {
        // Unknown or already finished stream: a late frame, dropped.
        return;
    };
    if entry.buffered.saturating_add(weight) > shared.stream_buffer_bytes {
        // A peer that sends past its credit has broken the protocol. Fail this
        // stream alone and let the scheduler know, without holding up anybody
        // else's.
        drop(streams);
        shared.fail_stream(id);
        return;
    }
    entry.buffered += weight;
    let sender = entry.sender.clone();
    drop(streams);
    // Unbounded, so this never waits; a closed receiver means the connection
    // is gone and the frame is late.
    let _ = sender.send(frame);
}
