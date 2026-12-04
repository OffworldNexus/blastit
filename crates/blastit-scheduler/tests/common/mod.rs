//! The in-process world the scheduler tests run in.
//!
//! Nothing here forks: a fake init answers `SPAWN` with a real `socketpair`
//! end, and a fake view task on the other end plays a script. The fake client
//! speaks frames on `http.chan` directly. That is the whole of blastit as far
//! as the scheduler can tell, which is exactly what these tests need.

#![allow(dead_code)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use blastit_events::Event;
use blastit_frame::{
    Ctl, Decoder, DoneOutcome, ExitStatus, Frame, INITIAL_WINDOW, Limits, MIN_LENGTH, ReqHead,
    RequestCost, RespHead, Scheme, TypeCode,
};
use blastit_manifest::{Manifest, RoutingTable, UidLayout};
use blastit_scheduler::{
    CtlChannel, Emit, MemoryProbe, SchedulerConfig, SchedulerError, routes_from_manifest, run,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::{Notify, Semaphore, mpsc};
use tokio::task::JoinHandle;

/// How many `yield_now` round trips a spin-wait may take before it gives up.
///
/// A spin-wait never parks, so it never lets tokio's paused clock advance:
/// tests that must not trip a timeout spin instead of awaiting.
const SPIN_BUDGET: usize = 200_000;

/// A view's canned behaviour.
#[derive(Clone)]
pub enum Script {
    /// `READY`, then a `200` with `body` and `DONE { Completed }`.
    Answer { body: Vec<u8> },
    /// The answer, without the `DONE`: the response is complete but the worker
    /// slot is not released.
    NoDone { body: Vec<u8> },
    /// The answer, with `DONE` only after the gate is notified.
    Gated { body: Vec<u8>, gate: Arc<Notify> },
    /// `READY`, then a `RESP_HEAD` and nothing else.
    HeadOnly,
    /// `READY`, then silence.
    Silent,
    /// `READY`, then `DONE` only when a `CANCEL` arrives.
    WaitCancel,
    /// No `READY` at all, then the socket closes after `after`.
    NeverReady { after: Duration },
    /// `READY` only after `after`, then silence: a worker that has been reported
    /// (`SPAWNED`) but is still starting — the window growth must wait for
    /// before the first memory measurement (§4.3).
    ReadyAfter { after: Duration },
    /// `READY`, then the socket closes.
    ReadyThenExit,
    /// `READY`, then the socket closes as soon as a request arrives.
    ExitOnHead,
    /// `READY`, then answers, but first writes a frame under a foreign id.
    ForeignId { body: Vec<u8> },
    /// `READY`, then holds every request until it is granted a permit.
    Hold { body: Vec<u8>, gate: Arc<Semaphore> },
    /// `READY`, then a `RESP_HEAD`, a `RESP_ABORT` and `DONE` for each request.
    AbortAfterHead,
    /// `READY`, then a `RESP_ABORT` and `DONE`, with no head at all.
    AbortWithoutHead,
    /// `READY`, then: every `REQ_BODY` is consumed and granted back with a
    /// `WINDOW`, and the request is answered when `REQ_END` arrives.
    Consume { body: Vec<u8> },
    /// `READY`, then the answer, and `DONE` twice.
    DoubleDone { body: Vec<u8> },
    /// `READY`, then `DONE` after a delay, with no response at all.
    DelayedDone { after: Duration },
    /// `READY`, then a head and `count` body frames of `chunk` bytes, ignoring
    /// any credit: it breaks flow control on purpose (§3.1).
    OverCredit { chunk: usize, count: usize },
    /// `READY`, then it grants `window` bytes of request-body credit per
    /// request and stops reading altogether: the scheduler's queue towards it
    /// is what has to stay bounded.
    Deaf { window: u32 },
    /// `READY`, then a `200` with `body`, a `RESP_END_COST` reporting `cost`
    /// and a `DONE` (D5): what the fair-queuing tests need to say how much a
    /// request cost the view.
    Cost { body: Vec<u8>, cost: RequestCost },
    /// Like [`Script::Cost`], but each request waits for a permit before it is
    /// answered, so the test decides when it ends — and therefore how long the
    /// scheduler observed it.
    HeldCost {
        body: Vec<u8>,
        cost: RequestCost,
        gate: Arc<Semaphore>,
    },
    /// A spinner (ADR-0018): each request is held until `gate` grants a permit,
    /// and it spends the time it was held as CPU, so it sends that as a `COST`
    /// before its `200`. `extra` is added on top: a view that overclaims its CPU
    /// is what the scheduler's wall-time cap is for.
    Spin {
        body: Vec<u8>,
        gate: Arc<Semaphore>,
        extra: Duration,
    },
    /// `READY`, then the given frames for every request, in order, with the
    /// request's id: a view that says exactly what the test writes, for the
    /// `COST` rules.
    Raw { frames: Vec<Frame> },
    /// `READY`, then each request is held until `gate` grants a permit. It then
    /// sends `streamed` ns of CPU as a `COST` before its answer, and ends with a
    /// `RESP_END_COST` reporting `end_cpu` ns as the request's total. This is a
    /// view that streams its CPU and then reports the total at the end, the shape
    /// the no-double-charge rule is about (ADR-0018).
    CostThenEnd {
        streamed: u64,
        end_cpu: u64,
        gate: Arc<Semaphore>,
    },
    /// `READY`, then each request is held until `gate` grants a permit. It then
    /// streams, as a `COST`, the CPU its own process has spent as `/proc` reports
    /// it at that moment, and ends with a `RESP_END_COST` reporting the same total:
    /// a burning view that streams its whole kernel total (ADR-0018 point 7).
    StreamsKernelTotal { gate: Arc<Semaphore> },
    /// `READY`, then a response with **any** status, and a `DONE` carrying a
    /// chosen outcome: the frames `MB.3.41` moved a completed `5xx`'s label and
    /// its `R19` charge onto.
    ///
    /// The head and body go out the moment the request arrives, so the
    /// scheduler's floor — dispatch to the view's first frame — stays at
    /// nothing. With a `gate`, the response *end* and then the `DONE` each wait
    /// for a permit, so a test places both on the paused clock; without one,
    /// both follow immediately. That is what lets a test tell the three spans
    /// apart: the report the view sends, the time the scheduler observed
    /// (dispatch to `DONE`), and the event's own arrival-to-last-byte
    /// `duration_ms`.
    AnswerStatus {
        status: u16,
        body: Vec<u8>,
        /// `RESP_END_COST`'s report when set, a plain `RESP_END` when not.
        cost: Option<RequestCost>,
        /// What the `DONE` says: `Bailed` for a contained `exit()`/`die()`/
        /// fatal, `Completed` for a handler that returned — even out of a
        /// `5xx` it answered itself.
        outcome: DoneOutcome,
        /// One permit per frame that waits, in order: the response end, then
        /// the `DONE`.
        gate: Option<Arc<Semaphore>>,
    },
    /// `READY`, then a `status` head and a `DONE` whose outcome byte is `code`,
    /// written raw.
    ///
    /// The typed encoder only produces the four outcomes this build defines, so
    /// this is the one way to put a value it does not (`4`) on a `view.chan` —
    /// which only a compromised, or a later, view would send.
    RawDone { status: u16, code: u8 },
    /// `READY`, then each request is held until `gate` grants it a permit; the
    /// request is then finished with **only** a `DONE` carrying `outcome`.
    ///
    /// This is a request the scheduler answered itself (`expire_requests`
    /// writes a `504` and cancels the view), whose thread is still alive and
    /// finishes afterwards — the shape `MB.3.45` has to keep out of the
    /// bailout bill.
    LateDone {
        outcome: DoneOutcome,
        gate: Arc<Semaphore>,
    },
    /// `READY`, then each request is held until `gate` is notified; the channel
    /// is then closed, after writing the answer if one is given.
    ///
    /// With an answer this is `php.rs`'s designed retire: `RESP_HEAD`,
    /// `RESP_END_COST` and `DONE`, then the process exits — the frames init's
    /// `Ctl::Exited` may overtake on the other channel (`MB.3.45`). Without
    /// one it is a view that really died mid-request: the channel closes with
    /// nothing written.
    SilentThenExit {
        answer: Option<(u16, RequestCost, DoneOutcome)>,
        gate: Arc<Notify>,
    },
}

/// What a script wants the view task to do after handling a frame.
enum Step {
    /// Keep reading.
    Continue,
    /// Close `view.chan`, which is what a dying process looks like.
    Close,
    /// Hold this request until the gate grants a permit.
    Hold(u32),
}

/// A fake memory model for the §8 Sizing tests.
///
/// Aggregate usage starts at `base` and grows by `per_view` every time the
/// fake init forks a view process, which is what §9.2 #2 says a fork does under
/// gVisor: the child copies the 2 MiB chunks of the preloaded heap it writes
/// to. Tests read or set the usage directly, and the scheduler sees it through
/// [`Memory::probe`].
pub struct Memory {
    usage: AtomicU64,
    per_view: u64,
}

impl Memory {
    /// A machine holding `base` bytes in which each view process costs
    /// `per_view` more, in bytes.
    pub fn new(base: u64, per_view: u64) -> Arc<Self> {
        Arc::new(Self {
            usage: AtomicU64::new(base),
            per_view,
        })
    }

    /// The probe the scheduler reads through: the usage right now.
    pub fn probe(self: &Arc<Self>) -> MemoryProbe {
        let model = self.clone();
        MemoryProbe::new(move || Some(model.usage()))
    }

    /// The usage right now, in bytes.
    pub fn usage(&self) -> u64 {
        self.usage.load(Ordering::Relaxed)
    }

    /// Sets the usage, as a machine going under or over a watermark would.
    pub fn set(&self, bytes: u64) {
        self.usage.store(bytes, Ordering::Relaxed);
    }

    /// Records one more forked view process.
    fn fork(&self) {
        self.usage.fetch_add(self.per_view, Ordering::Relaxed);
    }
}

/// Everything the fake init and the fake views saw.
#[derive(Default)]
pub struct Log {
    /// Frames a view received, as `(route, request id, frame)`.
    pub received: Vec<(usize, u32, Frame)>,
    /// Routes whose view channel was closed.
    pub closed: Vec<usize>,
    /// Routes init was asked to spawn, in order.
    pub spawns: Vec<usize>,
    /// `RETIRE` messages init received, as `(route, reason)`.
    pub retires: Vec<(usize, String)>,
    /// Every process init forked, as `(route, pid)`.
    pub pids: Vec<(usize, u32)>,
    /// The fake view tasks, with the process init gave them, so a test can stop
    /// one the way a dead process stops itself (`MB.3.45`).
    pub handles: Vec<(usize, u32, JoinHandle<()>)>,
    /// Frames a worker received, as `(route, pid, request id, frame)`.
    ///
    /// [`Log::received`] is route-keyed and stays that way: a pool's tests need
    /// to say *which* worker of a route saw a frame.
    pub by_process: Vec<(usize, u32, u32, Frame)>,
    /// `(route, pid)` of every worker whose channel closed.
    pub closed_by_process: Vec<(usize, u32)>,
    /// `RETIRE` messages init received, as `(route, pid, reason)`.
    ///
    /// [`Log::retires`] keeps its `(route, reason)` shape for the suites that
    /// assert on it; the pid lives here.
    pub retired_pids: Vec<(usize, u32, String)>,
    /// Every `SPAWNED` the fake init actually delivered, as `(route, pid)`.
    ///
    /// With [`Options::park_spawned`] set this trails [`Log::pids`], which is
    /// what makes "one `SPAWN` in flight" observable.
    pub spawned_sent: Vec<(usize, u32)>,
    /// The real process each fake view stands for, by its pid. The scheduler
    /// reads `/proc/<pid>/stat` for these, so they are what makes the kernel
    /// floor real (ADR-0018 point 7). Killed by [`World::stop_view`] and when the
    /// world drops.
    pub processes: Vec<(u32, Child)>,
}

/// What the real process behind a fake view does (see [`Log::processes`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewProcess {
    /// Sleeps: a quiet view that spends no CPU.
    Idle,
    /// Spends CPU and exits, like a view that burned its request's time before
    /// it bailed out. Its CPU total is what the kernel floor charges.
    Burn,
}

impl Log {
    /// The frames view `route` received.
    pub fn received_by(&self, route: usize) -> Vec<(u32, Frame)> {
        self.received
            .iter()
            .filter(|(seen, _, _)| *seen == route)
            .map(|(_, id, frame)| (*id, frame.clone()))
            .collect()
    }

    /// The frames worker `pid` received.
    pub fn received_by_pid(&self, pid: u32) -> Vec<(u32, Frame)> {
        self.by_process
            .iter()
            .filter(|(_, seen, _, _)| *seen == pid)
            .map(|(_, _, id, frame)| (*id, frame.clone()))
            .collect()
    }

    /// The request ids view `route` saw `REQ_HEAD` for.
    pub fn request_ids(&self, route: usize) -> Vec<u32> {
        self.received
            .iter()
            .filter(|(seen, _, frame)| *seen == route && matches!(frame, Frame::ReqHead(_)))
            .map(|(_, id, _)| *id)
            .collect()
    }

    /// The request ids worker `pid` saw `REQ_HEAD` for.
    pub fn request_ids_of(&self, pid: u32) -> Vec<u32> {
        self.by_process
            .iter()
            .filter(|(_, seen, _, frame)| *seen == pid && matches!(frame, Frame::ReqHead(_)))
            .map(|(_, _, id, _)| *id)
            .collect()
    }

    /// Whether view `route` received a frame matching `pred`.
    pub fn saw(&self, route: usize, pred: impl Fn(&Frame) -> bool) -> bool {
        self.received
            .iter()
            .any(|(seen, _, frame)| *seen == route && pred(frame))
    }

    /// Every pid `route` was asked to retire, with the reason, in order.
    pub fn retired_pids_of(&self, route: usize) -> Vec<(u32, String)> {
        self.retired_pids
            .iter()
            .filter(|(seen, _, _)| *seen == route)
            .map(|(_, pid, reason)| (*pid, reason.clone()))
            .collect()
    }
}

/// The fake client's end of `http.chan`.
///
/// It tracks flow control the way a real front end does (§3.1): it never sends
/// more request-body bytes than the credit it has, and it grants response-body
/// credit as it "writes" the body out.
///
/// Writing is *queued*, not done here (D5): a real front end keeps reading
/// `http.chan` while its requests wait in the scheduler's admission queue, and a
/// test that had to wait for the scheduler to read before it could send the next
/// request would wedge on exactly the state these tests set up — a full queue.
/// [`Http::send`] hands the bytes to [`writer_task`], which never blocks the
/// test; the read half stays here, because every look at the world goes through
/// it.
pub struct Http {
    stream: OwnedReadHalf,
    /// Frames on their way out, in order, on the writer task.
    to_send: mpsc::UnboundedSender<Outgoing>,
    decoder: Decoder,
    inbox: VecDeque<(u32, Frame)>,
    closed: bool,
    /// Request-body bytes this client may still send per stream.
    upload: HashMap<u32, u32>,
    /// Response-body bytes this client has granted per stream.
    download: HashMap<u32, u32>,
    /// Total request-body credit granted back per stream, for tests.
    granted: HashMap<u32, u64>,
}

/// What the test client queues for [`writer_task`].
enum Outgoing {
    /// Bytes to write, already encoded.
    Bytes(Vec<u8>),
    /// Shut the write half down, which is what finishing EOF looks like.
    Close,
}

/// Writes what the test sends, in order, on a task of its own.
///
/// This is the piece that keeps a queued request from wedging the test: when the
/// scheduler stops reading — its own inbound queue is full, which is what a
/// full admission queue looks like from here — this task blocks in `write_all`
/// while the test keeps sending, asserting and looking at the world.
async fn writer_task(mut write: OwnedWriteHalf, mut outgoing: mpsc::UnboundedReceiver<Outgoing>) {
    while let Some(message) = outgoing.recv().await {
        match message {
            Outgoing::Bytes(bytes) => {
                if write.write_all(&bytes).await.is_err() {
                    return;
                }
            }
            Outgoing::Close => {
                let _ = write.shutdown().await;
                return;
            }
        }
    }
}

impl Http {
    fn new(stream: UnixStream) -> Self {
        let (stream, write) = stream.into_split();
        let (to_send, outgoing) = mpsc::unbounded_channel();
        tokio::spawn(writer_task(write, outgoing));
        Self {
            stream,
            to_send,
            decoder: Decoder::new(Limits::default()),
            inbox: VecDeque::new(),
            closed: false,
            upload: HashMap::new(),
            download: HashMap::new(),
            granted: HashMap::new(),
        }
    }

    /// Decodes whatever arrived, keeping the client's credit up to date.
    ///
    /// A `WINDOW` is pure flow control: it is accounted for and never queued,
    /// so a test that looks at a stream's response sees only the response.
    fn ingest(&mut self, bytes: &[u8]) {
        self.decoder.push(bytes);
        while let Ok(Some((id, frame))) = self.decoder.next_frame() {
            if let Frame::Window { bytes } = frame {
                let credit = self.upload.entry(id).or_insert(INITIAL_WINDOW);
                *credit = credit.saturating_add(bytes);
                let granted = self.granted.entry(id).or_insert(0);
                *granted = granted.saturating_add(u64::from(bytes));
                continue;
            }
            self.inbox.push_back((id, frame));
        }
    }

    /// Encodes one frame and queues it for the writer task.
    ///
    /// It yields once, so the writer usually has it on the wire before the
    /// caller looks at anything — but it never waits for the scheduler to take
    /// it, which is the difference between a test that can fill the scheduler's
    /// queue and one that cannot.
    pub async fn send(&mut self, id: u32, frame: &Frame) {
        let mut wire = Vec::new();
        Limits::default().encode(frame, id, &mut wire).unwrap();
        self.queue(wire).await;
    }

    /// Queues already-encoded bytes, yielding so the writer task can run.
    async fn queue(&mut self, bytes: Vec<u8>) {
        if self.to_send.send(Outgoing::Bytes(bytes)).is_err() {
            // The writer task is gone only when the scheduler's end is, which
            // every caller finds out through `closed()`.
            self.closed = true;
        }
        tokio::task::yield_now().await;
    }

    /// Sends a request head, which is what starts a stream's credit.
    pub async fn send_head(&mut self, id: u32, head: ReqHead) {
        self.upload.entry(id).or_insert(INITIAL_WINDOW);
        self.download.entry(id).or_insert(INITIAL_WINDOW);
        self.send(id, &Frame::ReqHead(head)).await;
    }

    /// Writes a body, chunked, under the credit the scheduler granted.
    pub async fn send_body(&mut self, id: u32, body: &[u8]) {
        self.send_body_inner(id, body, false).await;
    }

    /// Writes a body *ignoring* credit, which breaks the protocol on purpose.
    pub async fn send_body_forced(&mut self, id: u32, body: &[u8]) {
        self.send_body_inner(id, body, true).await;
    }

    async fn send_body_inner(&mut self, id: u32, body: &[u8], ignore_credit: bool) {
        let mut offset = 0;
        let mut reads = 0;
        while offset < body.len() {
            self.poll();
            if !ignore_credit {
                let credit = *self.upload.entry(id).or_insert(INITIAL_WINDOW);
                if credit == 0 {
                    // Wait for the view to consume some of what it has, which
                    // is what a real front end does.
                    assert!(
                        !self.stream_over(id),
                        "stream {id} ended while waiting for body credit"
                    );
                    assert!(reads < 64, "no credit for stream {id} after {reads} reads");
                    reads += 1;
                    let mut buf = [0u8; 8192];
                    let read = self.stream.read(&mut buf).await.unwrap();
                    assert!(read > 0, "http.chan closed while uploading");
                    self.ingest(&buf[..read]);
                    continue;
                }
                let take = (credit as usize).min(body.len() - offset).min(16 * 1024);
                self.send(id, &Frame::ReqBody(body[offset..offset + take].to_vec()))
                    .await;
                *self.upload.get_mut(&id).unwrap() -= take as u32;
                offset += take;
            } else {
                let take = (body.len() - offset).min(64 * 1024);
                self.send(id, &Frame::ReqBody(body[offset..offset + take].to_vec()))
                    .await;
                offset += take;
            }
        }
    }

    /// Sends raw bytes on `http.chan`, which a real http would never do.
    pub async fn send_raw(&mut self, bytes: &[u8]) {
        self.queue(bytes.to_vec()).await;
    }

    /// Sends a whole request: head, body and end.
    pub async fn send_request(&mut self, id: u32, head: ReqHead, body: &[u8]) {
        self.send_head(id, head).await;
        self.send_body(id, body).await;
        self.send(id, &Frame::ReqEnd).await;
    }

    /// Whether this stream already ended: a response terminator or a `CANCEL`.
    fn stream_over(&mut self, id: u32) -> bool {
        self.inbox.iter().any(|(stream, frame)| {
            *stream == id
                && matches!(
                    frame,
                    Frame::RespEnd
                        | Frame::RespEndCost { .. }
                        | Frame::RespAbort { .. }
                        | Frame::Cancel
                )
        })
    }

    /// Grants the view more response-body credit (§3.1).
    pub async fn grant(&mut self, id: u32, bytes: u32) {
        let credit = self.download.entry(id).or_insert(INITIAL_WINDOW);
        *credit = credit.saturating_add(bytes);
        self.send(id, &Frame::Window { bytes }).await;
    }

    /// Total request-body credit the view has granted back on a stream.
    pub fn granted_bytes(&mut self, id: u32) -> u64 {
        self.poll();
        self.granted.get(&id).copied().unwrap_or(0)
    }

    /// How much request-body credit this client has left on a stream.
    pub fn upload_credit(&mut self, id: u32) -> u32 {
        self.poll();
        *self.upload.entry(id).or_insert(INITIAL_WINDOW)
    }

    /// Writes whatever the scheduler sent, without waiting.
    pub fn poll(&mut self) {
        let mut buf = [0u8; 8192];
        loop {
            match self.stream.try_read(&mut buf) {
                Ok(0) => {
                    self.closed = true;
                    return;
                }
                Ok(read) => self.ingest(&buf[..read]),
                Err(_) => return,
            }
        }
    }

    /// The frames of a finished response for `id`, if they have all arrived.
    ///
    /// Nothing is consumed until the terminating frame is buffered: a response
    /// read in pieces must not lose its head to an earlier look.
    fn take_response(&mut self, id: u32) -> Option<Vec<Frame>> {
        let end = self.inbox.iter().position(|(stream, frame)| {
            *stream == id
                && matches!(
                    frame,
                    Frame::RespEnd | Frame::RespEndCost { .. } | Frame::RespAbort { .. }
                )
        })?;
        let mut frames = Vec::new();
        let mut rest = VecDeque::new();
        for (index, (stream, frame)) in self.inbox.drain(..).enumerate() {
            if stream == id && index <= end {
                frames.push(frame);
            } else {
                rest.push_back((stream, frame));
            }
        }
        self.inbox = rest;
        Some(frames)
    }

    /// Waits for the response head for `id`, spinning so time stands still.
    ///
    /// This is what a test waits on when the *head* is the thing that must be on
    /// the wire before it moves the clock: the view's own log entry is written
    /// before it sends anything, so it cannot say the floor exists yet. The head
    /// stays in the inbox, where [`Http::response`] picks it up.
    pub async fn await_head(&mut self, id: u32) -> RespHead {
        for _ in 0..SPIN_BUDGET {
            self.poll();
            let head = self.inbox.iter().find_map(|(stream, frame)| match frame {
                Frame::RespHead(head) if *stream == id => Some(head.clone()),
                _ => None,
            });
            if let Some(head) = head {
                return head;
            }
            tokio::task::yield_now().await;
        }
        panic!(
            "no response head for stream {id}; inbox holds {:?}",
            self.inbox
        );
    }

    /// Waits for a complete response for `id`, spinning so time stands still.
    pub async fn response(&mut self, id: u32) -> Vec<Frame> {
        for _ in 0..SPIN_BUDGET {
            self.poll();
            if let Some(frames) = self.take_response(id) {
                return frames;
            }
            tokio::task::yield_now().await;
        }
        panic!("no response for stream {id}; inbox holds {:?}", self.inbox);
    }

    /// Waits for a complete response for `id`, allowing timers to fire.
    ///
    /// This one parks when there is nothing to do, which is what makes tokio's
    /// paused clock advance to the next deadline: it is the way to observe a
    /// `504` or a `503` that only a timeout can produce.
    pub async fn awaited_response(&mut self, id: u32) -> Vec<Frame> {
        loop {
            self.poll();
            if let Some(frames) = self.take_response(id) {
                return frames;
            }
            let mut buf = [0u8; 8192];
            let read = self
                .stream
                .read(&mut buf)
                .await
                .expect("http.chan stayed open");
            assert!(read > 0, "http.chan closed while waiting for stream {id}");
            self.ingest(&buf[..read]);
        }
    }

    /// Whether the scheduler closed its end of `http.chan`.
    pub fn closed(&mut self) -> bool {
        self.poll();
        self.closed
    }

    /// Closes the client's end of `http.chan`, which ends the scheduler's run.
    pub async fn close(&mut self) {
        let _ = self.to_send.send(Outgoing::Close);
        tokio::task::yield_now().await;
    }

    /// Every frame buffered so far, leaving the inbox empty.
    pub fn take_all(&mut self) -> Vec<(u32, Frame)> {
        self.poll();
        self.inbox.drain(..).collect()
    }

    /// Frames still buffered that no test has taken yet.
    pub fn leftover(&mut self) -> Vec<(u32, Frame)> {
        self.poll();
        self.inbox.iter().cloned().collect()
    }
}

/// The scheduler, its fake peers, and everything they recorded.
pub struct World {
    pub cfg: SchedulerConfig,
    pub http: Http,
    pub events: Arc<Mutex<Vec<Event>>>,
    pub log: Arc<Mutex<Log>>,
    /// The scripts init gives new views; a test may replace one between
    /// spawns.
    pub scripts: Arc<Mutex<HashMap<usize, Script>>>,
    /// A raw `ctl.chan` sender towards the scheduler, for messages only init
    /// would send.
    pub ctl: mpsc::UnboundedSender<(Ctl, Option<OwnedFd>)>,
    /// The scheduler's future.
    run: Option<JoinHandle<Result<(), SchedulerError>>>,
}

/// The knobs a test turns before [`World::start`].
pub struct Options {
    pub cfg: SchedulerConfig,
    /// The `Blastfile` the world boots, as a user would write it.
    pub manifest: String,
    pub scripts: Arc<Mutex<HashMap<usize, Script>>>,
    pub exit_on_retire: bool,
    /// A fake memory model whose usage the fake init grows on every fork.
    pub memory_model: Option<Arc<Memory>>,
    /// `per_process_cap` overrides, by route: what an `entrypoint php` route
    /// says (`ADR-0015` decision 1).
    pub per_process_caps: HashMap<usize, u32>,
    /// `process_pool` overrides, by route.
    pub process_pools: HashMap<usize, bool>,
    /// Scripts that apply to the `index`-th `SPAWN` of a route (0-based) instead
    /// of that route's script, so one route can hold its first request and lose
    /// its second fork before `READY` (R9).
    pub scripts_by_spawn: BTreeMap<(usize, usize), Script>,
    /// When set, the fake init parks every owed `SPAWNED` and delivers one per
    /// permit, so a test can say how many forks are in flight (§4.3, R3).
    pub park_spawned: Option<Arc<Semaphore>>,
    /// What the real process behind each fake view does ([`ViewProcess`]).
    pub view_process: ViewProcess,
}

impl Options {
    /// The default configuration and a one-view `Blastfile` that matches
    /// everything, with the unacknowledged `raw` body a streaming test needs.
    pub fn new() -> Self {
        Self {
            cfg: SchedulerConfig {
                max_workers: 4,
                queue_size: 8,
                queue_timeout: Duration::from_secs(60),
                request_timeout: Duration::from_secs(30),
                ..SchedulerConfig::default()
            },
            manifest: "view app \"/*\" {\n  body raw unvalidated\n}\n".to_string(),
            scripts: Arc::new(Mutex::new(HashMap::new())),
            exit_on_retire: true,
            memory_model: None,
            per_process_caps: HashMap::new(),
            process_pools: HashMap::new(),
            scripts_by_spawn: BTreeMap::new(),
            park_spawned: None,
            view_process: ViewProcess::Idle,
        }
    }

    /// Replaces the manifest with a `Blastfile`, read by the product's one
    /// parser ([`Manifest::from_blastfile_str`]).
    pub fn blastfile(mut self, source: &str) -> Self {
        self.manifest = source.to_string();
        self
    }

    /// Gives route `route` a script.
    pub fn script(self, route: usize, script: Script) -> Self {
        self.scripts
            .lock()
            .expect("scripts lock")
            .insert(route, script);
        self
    }

    /// Gives the `index`-th `SPAWN` of `route` (0-based) its own script.
    pub fn script_for_spawn(mut self, route: usize, index: usize, script: Script) -> Self {
        self.scripts_by_spawn.insert((route, index), script);
        self
    }

    /// Makes `model` the machine's memory: the scheduler reads it through a
    /// probe, and the fake init grows it by the model's per-view cost on every
    /// `SPAWN`, the way §9.2 #2 says a fork does.
    pub fn memory(mut self, model: Arc<Memory>) -> Self {
        self.cfg.memory_usage = Some(model.probe());
        self.memory_model = Some(model);
        self
    }

    /// Sets route `route`'s per-process request ceiling (`per_process_cap`).
    pub fn cap_route(mut self, route: usize, cap: u32) -> Self {
        self.per_process_caps.insert(route, cap);
        self
    }

    /// Sets whether route `route` may own more than one process
    /// (`process_pool`).
    pub fn pool_route(mut self, route: usize, pooled: bool) -> Self {
        self.process_pools.insert(route, pooled);
        self
    }

    /// Parks every owed `SPAWNED` behind `gate`: one delivery per permit.
    pub fn park_spawned(mut self, gate: Arc<Semaphore>) -> Self {
        self.park_spawned = Some(gate);
        self
    }
}

/// Starts the real process a fake view stands for.
fn spawn_process(kind: ViewProcess) -> Child {
    let mut command = match kind {
        ViewProcess::Idle => {
            let mut command = Command::new("sleep");
            command.arg("3600");
            command
        }
        ViewProcess::Burn => {
            // Dash's arithmetic and `[` are builtins, so this is pure CPU.
            let mut command = Command::new("sh");
            command
                .arg("-c")
                .arg("i=0; while [ $i -lt 400000 ]; do i=$((i+1)); done");
            command
        }
    };
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command.spawn().expect("a process for the fake view")
}

impl Default for Options {
    fn default() -> Self {
        Self::new()
    }
}

impl World {
    /// Starts the scheduler with a fake init and a fake client.
    pub fn start(options: Options) -> Self {
        let manifest = Manifest::from_blastfile_str(&options.manifest).expect("valid manifest");
        let table = RoutingTable::new(&manifest).expect("valid routing table");
        let mut routes = routes_from_manifest(&manifest, &UidLayout::default());
        // The concurrency facts are boot data the composition root writes from
        // the provider it admitted (`ADR-0015` decision 1); nothing in the
        // manifest can say them, so the test says them here.
        for (route, cap) in &options.per_process_caps {
            if let Some(info) = routes.get_mut(*route) {
                info.per_process_cap = Some(*cap);
            }
        }
        for (route, pooled) in &options.process_pools {
            if let Some(info) = routes.get_mut(*route) {
                info.process_pool = *pooled;
            }
        }
        // The mounts are the file's, not a route's (§9.2): the real boot hands
        // them over beside the route table, so the fake one does too.
        let mut cfg = options.cfg.clone();
        cfg.mounts = manifest.mounts().to_vec();
        let (scheduler_end, client_end) = UnixStream::pair().expect("http socketpair");
        let (to_init, mut from_scheduler) = mpsc::unbounded_channel::<Ctl>();
        let (to_scheduler, from_init) = mpsc::unbounded_channel::<(Ctl, Option<OwnedFd>)>();
        let ctl_tx = to_scheduler.clone();
        let events = Arc::new(Mutex::new(Vec::new()));
        let collected = events.clone();
        let emit: Emit = Arc::new(move |event: Event| {
            collected.lock().expect("events lock").push(event);
        });
        let log = Arc::new(Mutex::new(Log::default()));
        let view_log = log.clone();

        let fake = FakeCtl { to_init, from_init };
        let run = tokio::spawn(run(cfg.clone(), routes, table, scheduler_end, fake, emit));

        let scripts = options.scripts.clone();
        let exit_on_retire = options.exit_on_retire;
        let memory_model = options.memory_model.clone();
        let scripts_by_spawn = options.scripts_by_spawn.clone();
        let park_spawned = options.park_spawned.clone();
        let view_process = options.view_process;
        let init_log = log.clone();
        tokio::spawn(async move {
            // How many `SPAWN`s each route has had, so a test can script one
            // particular fork of a route.
            let mut forks: BTreeMap<usize, usize> = BTreeMap::new();
            // Owed `SPAWNED`s, when the test parked them (§4.3).
            let mut owed: VecDeque<(usize, u32, OwnedFd)> = VecDeque::new();
            loop {
                // A permit, or a message; whichever comes first. With nothing
                // parked this is just the receive the fake init always did.
                let message = if owed.is_empty() {
                    from_scheduler.recv().await
                } else if let Some(gate) = &park_spawned {
                    tokio::select! {
                        biased;
                        message = from_scheduler.recv() => message,
                        permit = gate.clone().acquire_owned() => {
                            if let Ok(permit) = permit {
                                permit.forget();
                            }
                            deliver_spawned(&mut owed, &to_scheduler, &init_log);
                            continue;
                        }
                    }
                } else {
                    deliver_spawned(&mut owed, &to_scheduler, &init_log);
                    from_scheduler.recv().await
                };
                let Some(message) = message else { break };
                match message {
                    Ctl::Spawn { route } => {
                        let route = route as usize;
                        let index = forks.entry(route).or_insert(0);
                        let script = scripts_by_spawn
                            .get(&(route, *index))
                            .cloned()
                            .or_else(|| scripts.lock().expect("scripts lock").get(&route).cloned())
                            .unwrap_or(Script::Answer {
                                body: b"hello".to_vec(),
                            });
                        *index += 1;
                        // The view's pid is a real process's, so `/proc` answers
                        // for it.
                        let child = spawn_process(view_process);
                        let pid = child.id();
                        init_log
                            .lock()
                            .expect("log lock")
                            .processes
                            .push((pid, child));
                        // §9.2 #2: by the time init reports the fork, the copy
                        // it costs is part of the aggregate reading.
                        if let Some(model) = &memory_model {
                            model.fork();
                        }
                        let (for_scheduler, for_view) =
                            UnixStream::pair().expect("view socketpair");
                        init_log.lock().expect("log lock").spawns.push(route);
                        init_log.lock().expect("log lock").pids.push((route, pid));
                        let handle =
                            tokio::spawn(view_task(route, pid, for_view, script, init_log.clone()));
                        init_log
                            .lock()
                            .expect("log lock")
                            .handles
                            .push((route, pid, handle));
                        let std_stream: StdUnixStream =
                            for_scheduler.into_std().expect("std UnixStream");
                        let fd: OwnedFd = std_stream.into();
                        if park_spawned.is_some() {
                            owed.push_back((route, pid, fd));
                        } else {
                            send_spawned(&to_scheduler, &init_log, route, pid, fd);
                        }
                    }
                    Ctl::Retire {
                        route,
                        pid: view_pid,
                        reason,
                    } => {
                        init_log
                            .lock()
                            .expect("log lock")
                            .retires
                            .push((route as usize, reason.clone()));
                        init_log.lock().expect("log lock").retired_pids.push((
                            route as usize,
                            view_pid,
                            reason,
                        ));
                        if exit_on_retire {
                            let _ = to_scheduler.send((
                                Ctl::Exited {
                                    route,
                                    pid: view_pid,
                                    status: ExitStatus::Signal(9),
                                },
                                None,
                            ));
                        }
                    }
                    // A real init kills every view of every route on a reload
                    // and reports each exit; the fake one does the same, though
                    // the scheduler is the sender of this message, so it never
                    // sees one.
                    Ctl::Reload => {
                        let pids: Vec<(usize, u32)> = init_log
                            .lock()
                            .expect("log lock")
                            .handles
                            .iter()
                            .map(|(route, pid, _)| (*route, *pid))
                            .collect();
                        for (route, pid) in pids {
                            stop_view(&init_log, pid);
                            let _ = to_scheduler.send((
                                Ctl::Exited {
                                    route: route as u32,
                                    pid,
                                    status: ExitStatus::Signal(9),
                                },
                                None,
                            ));
                        }
                    }
                    Ctl::Drain | Ctl::Spawned { .. } | Ctl::Exited { .. } => {}
                }
            }
        });

        Self {
            cfg,
            http: Http::new(client_end),
            events,
            log: view_log,
            scripts: options.scripts.clone(),
            ctl: ctl_tx,
            run: Some(run),
        }
    }

    /// Replaces a route's script for the next view spawned for it.
    pub fn set_script(&self, route: usize, script: Script) {
        self.scripts
            .lock()
            .expect("scripts lock")
            .insert(route, script);
    }

    /// Sends a `ctl.chan` message to the scheduler, as init would.
    pub fn ctl_send(&self, message: Ctl) {
        let _ = self.ctl.send((message, None));
    }

    /// Sends a `ctl.chan` message with a descriptor, as init does for
    /// `SPAWNED`.
    pub fn ctl_send_fd(&self, message: Ctl, fd: OwnedFd) {
        let _ = self.ctl.send((message, Some(fd)));
    }

    /// Tells init the view for `route` is gone, the way a crashed process would
    /// be reaped: the fake process stops too, so its end of `view.chan` closes
    /// after whatever it already wrote (`MB.3.45`).
    pub fn ctl_exit(&self, route: usize, pid: u32) {
        self.stop_view(pid);
        self.ctl_send(Ctl::Exited {
            route: route as u32,
            pid,
            status: ExitStatus::Signal(9),
        });
    }

    /// Stops the fake view process `pid`, which drops its end of `view.chan` —
    /// the ordered close a real exit produces.
    ///
    /// A test that wants the scheduler to hear about the exit *before* the
    /// channel closes — the race `Ctl::Exited` can win against `view.chan`, the
    /// `MB.3.48` flake — sends [`Ctl::Exited`] with [`World::ctl_send`] and
    /// closes the channel from the script instead.
    pub fn stop_view(&self, pid: u32) {
        stop_view(&self.log, pid);
    }

    /// Moves the paused clock forward, then lets the scheduler settle.
    ///
    /// This parks, so tokio's auto-advance can move the clock to whichever
    /// deadline comes first (this one, or a scheduler timer). The yields after
    /// it let the scheduler act before the test looks at anything.
    pub async fn advance(&self, by: Duration) {
        tokio::time::advance(by).await;
        for _ in 0..64 {
            tokio::task::yield_now().await;
        }
    }

    /// The `request` events emitted so far.
    pub fn requests(&self) -> Vec<blastit_events::RequestInfo> {
        self.events
            .lock()
            .expect("events lock")
            .iter()
            .filter_map(|event| match event.kind() {
                blastit_events::EventKind::Request(info) => Some(info.clone()),
                _ => None,
            })
            .collect()
    }

    /// The `request` event of the request that had this `path`, if emitted.
    pub fn event_by_path(&self, path: &str) -> Option<blastit_events::RequestInfo> {
        self.requests()
            .into_iter()
            .find(|event| event.path() == path)
    }

    /// The `process.retired` events emitted so far.
    pub fn retirements(&self) -> Vec<blastit_events::ProcessRetired> {
        self.events
            .lock()
            .expect("events lock")
            .iter()
            .filter_map(|event| match event.kind() {
                blastit_events::EventKind::ProcessRetired(retired) => Some(retired.clone()),
                _ => None,
            })
            .collect()
    }

    /// The `process.cap` events emitted so far (§8 Sizing).
    pub fn caps(&self) -> Vec<blastit_events::ProcessCap> {
        self.events
            .lock()
            .expect("events lock")
            .iter()
            .filter_map(|event| match event.kind() {
                blastit_events::EventKind::ProcessCap(cap) => Some(*cap),
                _ => None,
            })
            .collect()
    }

    /// The `route` field of every `request` event so far, in order.
    pub fn request_routes(&self) -> Vec<Option<String>> {
        self.events
            .lock()
            .expect("events lock")
            .iter()
            .filter_map(|event| match event.kind() {
                blastit_events::EventKind::Request(_) => Some(event.route().map(str::to_owned)),
                _ => None,
            })
            .collect()
    }

    /// The whole event stream, as encoded JSON lines.
    pub fn event_lines(&self) -> Vec<String> {
        self.events
            .lock()
            .expect("events lock")
            .iter()
            .map(blastit_events::encode_json)
            .collect()
    }

    /// Spins until `pred` holds, without letting the clock move.
    pub async fn until(&self, predicate: impl Fn(&World) -> bool) {
        for _ in 0..SPIN_BUDGET {
            if predicate(self) {
                return;
            }
            tokio::task::yield_now().await;
        }
        panic!("condition never became true");
    }

    /// Spins until `pred` holds, without letting the clock move.
    pub async fn spin_until(predicate: impl Fn() -> bool) {
        for _ in 0..SPIN_BUDGET {
            if predicate() {
                return;
            }
            tokio::task::yield_now().await;
        }
        panic!("condition never became true");
    }

    /// Waits for the scheduler to return and gives back its result.
    pub async fn finish(&mut self) -> Result<(), SchedulerError> {
        let handle = self.run.take().expect("the scheduler ran once");
        handle.await.expect("the scheduler task did not panic")
    }
}

/// The scheduler's end of `ctl.chan`, in memory.
struct FakeCtl {
    to_init: mpsc::UnboundedSender<Ctl>,
    from_init: mpsc::UnboundedReceiver<(Ctl, Option<OwnedFd>)>,
}

impl CtlChannel for FakeCtl {
    async fn send(&mut self, msg: Ctl) -> Result<(), SchedulerError> {
        self.to_init.send(msg).map_err(|_| SchedulerError::closed())
    }

    async fn recv(&mut self) -> Result<(Ctl, Option<OwnedFd>), SchedulerError> {
        self.from_init
            .recv()
            .await
            .ok_or_else(SchedulerError::closed)
    }
}

/// A fake view process: reads frames, logs them, and plays its script.
///
/// A `Hold` script keeps reading while it holds its requests: the view task
/// races its `view.chan` against a gate permit, so a held request does not
/// stop the process from receiving the rest of the request — or a `CANCEL`.
async fn view_task(
    route: usize,
    pid: u32,
    stream: UnixStream,
    mut script: Script,
    log: Arc<Mutex<Log>>,
) {
    let (mut read, mut write) = stream.into_split();
    let mut decoder = Decoder::new(Limits::default());
    let mut buf = vec![0u8; 8192];
    // Each held request with the instant it arrived: a spinner's CPU is the time
    // it was held.
    let mut pending: VecDeque<(u32, tokio::time::Instant)> = VecDeque::new();
    if let Script::ReadyAfter { after } = script {
        tokio::time::sleep(after).await;
        send_frame(&mut write, 0, &Frame::Ready).await;
    } else if !matches!(script, Script::NeverReady { .. }) {
        send_frame(&mut write, 0, &Frame::Ready).await;
    }
    if let Script::NeverReady { after } = script {
        tokio::time::sleep(after).await;
        close_view(&log, route, pid);
        return;
    }
    if matches!(script, Script::ReadyThenExit) {
        close_view(&log, route, pid);
        return;
    }
    loop {
        tokio::select! {
            biased;
            result = read.read(&mut buf) => {
                let read_bytes = match result {
                    Ok(0) | Err(_) => break,
                    Ok(count) => count,
                };
                decoder.push(&buf[..read_bytes]);
                loop {
                    match decoder.next_frame() {
                        Ok(Some((id, frame))) => {
                            {
                                let mut log = log.lock().expect("log lock");
                                log.received.push((route, id, frame.clone()));
                                log.by_process.push((route, pid, id, frame.clone()));
                            }
                            match script.step(id, &frame, &mut write).await {
                                Step::Continue => {}
                                Step::Close => {
                                    close_view(&log, route, pid);
                                    return;
                                }
                                Step::Hold(id) => {
                                    pending.push_back((id, tokio::time::Instant::now()));
                                }
                            }
                        }
                        Ok(None) => break,
                        Err(_) => {
                            close_view(&log, route, pid);
                            return;
                        }
                    }
                }
            }
            permit = script.permit(), if !pending.is_empty() => {
                let Some(permit) = permit else { break };
                if let Some((id, since)) = pending.pop_front() {
                    permit.forget();
                    let body = script.hold_body();
                    let kernel = script.kernel_total(pid);
                    if let Some(cpu_ns) = kernel.or_else(|| script.hold_spin(since.elapsed())) {
                        send_frame(&mut write, id, &Frame::Cost { cpu_ns }).await;
                    }
                    match kernel
                        .map(|cpu| RequestCost::new(0, Some(cpu)))
                        .or_else(|| script.hold_cost())
                    {
                        Some(cost) => answer_with_cost(&mut write, id, &body, cost, true).await,
                        None => answer(&mut write, id, &body, true).await,
                    }
                }
            }
        }
    }
    close_view(&log, route, pid);
}

/// Records that worker `pid` of `route` closed its `view.chan`, both ways the
/// log carries it.
fn close_view(log: &Arc<Mutex<Log>>, route: usize, pid: u32) {
    let mut log = log.lock().expect("log lock");
    log.closed.push(route);
    log.closed_by_process.push((route, pid));
}

/// Stops the fake view task of `pid`, which drops its end of `view.chan` — the
/// ordered close a real killed process produces.
fn stop_view(log: &Arc<Mutex<Log>>, pid: u32) {
    let mut log = log.lock().expect("log lock");
    if let Some((_, _, handle)) = log.handles.iter().find(|(_, id, _)| *id == pid) {
        handle.abort();
    }
    // The real process goes too, and is reaped, so its pid is gone from `/proc`
    // the way a crashed view's is.
    if let Some(index) = log.processes.iter().position(|(seen, _)| *seen == pid) {
        let (_, mut child) = log.processes.swap_remove(index);
        let _ = child.kill();
        let _ = child.wait();
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let processes = std::mem::take(&mut self.log.lock().expect("log lock").processes);
        for (_, mut child) in processes {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Delivers one `SPAWNED`, with the `view.chan` descriptor init holds for it.
fn send_spawned(
    to_scheduler: &mpsc::UnboundedSender<(Ctl, Option<OwnedFd>)>,
    log: &Arc<Mutex<Log>>,
    route: usize,
    pid: u32,
    fd: OwnedFd,
) {
    let _ = to_scheduler.send((
        Ctl::Spawned {
            route: route as u32,
            pid,
        },
        Some(fd),
    ));
    log.lock()
        .expect("log lock")
        .spawned_sent
        .push((route, pid));
}

/// Delivers the first parked `SPAWNED`, if the test left one owed.
fn deliver_spawned(
    owed: &mut VecDeque<(usize, u32, OwnedFd)>,
    to_scheduler: &mpsc::UnboundedSender<(Ctl, Option<OwnedFd>)>,
    log: &Arc<Mutex<Log>>,
) {
    if let Some((route, pid, fd)) = owed.pop_front() {
        send_spawned(to_scheduler, log, route, pid, fd);
    }
}

impl Script {
    /// Handles one frame, writing whatever the script answers.
    async fn step(
        &mut self,
        id: u32,
        frame: &Frame,
        write: &mut tokio::net::unix::OwnedWriteHalf,
    ) -> Step {
        let head = matches!(frame, Frame::ReqHead(_));
        match self {
            Script::Answer { body } => {
                if head {
                    answer(write, id, body, true).await;
                }
            }
            Script::NoDone { body } => {
                if head {
                    answer(write, id, body, false).await;
                }
            }
            Script::Gated { body, gate } => {
                if head {
                    answer(write, id, body, false).await;
                    gate.notified().await;
                    send_frame(
                        write,
                        id,
                        &Frame::Done {
                            outcome: DoneOutcome::Completed,
                        },
                    )
                    .await;
                }
            }
            Script::HeadOnly => {
                if head {
                    send_frame(write, id, &resp_head(200, 0)).await;
                }
            }
            Script::Silent => {}
            Script::Hold { body, gate } => {
                if head {
                    // A permit already granted answers at once; otherwise the
                    // request waits, and the process keeps reading.
                    match gate.clone().try_acquire_owned() {
                        Ok(permit) => {
                            permit.forget();
                            let body = body.clone();
                            answer(write, id, &body, true).await;
                        }
                        Err(_) => return Step::Hold(id),
                    }
                }
            }
            Script::WaitCancel => {
                if matches!(frame, Frame::Cancel) {
                    send_frame(
                        write,
                        id,
                        &Frame::Done {
                            outcome: DoneOutcome::Aborted,
                        },
                    )
                    .await;
                }
            }
            Script::NeverReady { .. } | Script::ReadyAfter { .. } | Script::ReadyThenExit => {}
            Script::ExitOnHead => {
                if head {
                    return Step::Close;
                }
            }
            Script::ForeignId { body } => {
                if head {
                    // A request id this view was never given: the scheduler must
                    // drop it instead of touching another view's stream.
                    send_frame(write, id.wrapping_add(1000), &resp_head(200, 0)).await;
                    answer(write, id, body, true).await;
                }
            }
            Script::AbortAfterHead => {
                if head {
                    send_frame(write, id, &resp_head(200, 0)).await;
                    send_frame(
                        write,
                        id,
                        &Frame::RespAbort {
                            reason: "app raised".to_string(),
                        },
                    )
                    .await;
                    send_frame(
                        write,
                        id,
                        &Frame::Done {
                            outcome: DoneOutcome::Errored,
                        },
                    )
                    .await;
                }
            }
            Script::AbortWithoutHead => {
                if head {
                    send_frame(
                        write,
                        id,
                        &Frame::RespAbort {
                            reason: "app raised".to_string(),
                        },
                    )
                    .await;
                    send_frame(
                        write,
                        id,
                        &Frame::Done {
                            outcome: DoneOutcome::Errored,
                        },
                    )
                    .await;
                }
            }
            Script::Consume { body } => match frame {
                // The app read this much of `wsgi.input`, so the client may
                // send that much more (§3.1).
                Frame::ReqBody(chunk) => {
                    let bytes = u32::try_from(chunk.len()).unwrap_or(u32::MAX);
                    send_frame(write, id, &Frame::Window { bytes }).await;
                }
                Frame::ReqEnd => {
                    let body = body.clone();
                    answer(write, id, &body, true).await;
                }
                _ => {}
            },
            Script::DoubleDone { body } => {
                if head {
                    answer(write, id, body, true).await;
                    // A second `DONE` for the same request id: the slot was
                    // already released, so nothing may happen.
                    send_frame(
                        write,
                        id,
                        &Frame::Done {
                            outcome: DoneOutcome::Completed,
                        },
                    )
                    .await;
                }
            }
            Script::DelayedDone { after } => {
                if head {
                    let after = *after;
                    tokio::time::sleep(after).await;
                    send_frame(
                        write,
                        id,
                        &Frame::Done {
                            outcome: DoneOutcome::Completed,
                        },
                    )
                    .await;
                }
            }
            Script::OverCredit { chunk, count } => {
                if head {
                    let (chunk, count) = (*chunk, *count);
                    send_frame(write, id, &resp_head(200, chunk * count)).await;
                    let payload = vec![b'x'; chunk];
                    for _ in 0..count {
                        send_frame(write, id, &Frame::RespBody(payload.clone())).await;
                    }
                    send_frame(write, id, &Frame::RespEnd).await;
                }
            }
            Script::Cost { body, cost } => {
                if head {
                    answer_with_cost(write, id, body, *cost, true).await;
                }
            }
            Script::Spin { body, gate, extra } => {
                if head {
                    match gate.clone().try_acquire_owned() {
                        Ok(permit) => {
                            permit.forget();
                            let cpu_ns = spin_cpu(Duration::ZERO, *extra);
                            send_frame(write, id, &Frame::Cost { cpu_ns }).await;
                            answer(write, id, body, true).await;
                        }
                        Err(_) => return Step::Hold(id),
                    }
                }
            }
            Script::StreamsKernelTotal { .. } => {
                if head {
                    return Step::Hold(id);
                }
            }
            Script::CostThenEnd {
                gate,
                streamed,
                end_cpu,
            } => {
                if head {
                    match gate.clone().try_acquire_owned() {
                        Ok(permit) => {
                            permit.forget();
                            let (streamed, end_cpu) = (*streamed, *end_cpu);
                            send_frame(write, id, &Frame::Cost { cpu_ns: streamed }).await;
                            let end = RequestCost::new(0, Some(end_cpu));
                            answer_with_cost(write, id, &[], end, true).await;
                        }
                        Err(_) => return Step::Hold(id),
                    }
                }
            }
            Script::Raw { frames } => {
                if head {
                    for frame in frames.clone() {
                        send_frame(write, id, &frame).await;
                    }
                }
            }
            Script::HeldCost { body, cost, gate } => {
                if head {
                    match gate.clone().try_acquire_owned() {
                        Ok(permit) => {
                            permit.forget();
                            answer_with_cost(write, id, body, *cost, true).await;
                        }
                        Err(_) => return Step::Hold(id),
                    }
                }
            }
            Script::AnswerStatus {
                status,
                body,
                cost,
                outcome,
                gate,
            } => {
                if head {
                    let (status, body, cost, outcome) = (*status, body.clone(), *cost, *outcome);
                    send_frame(write, id, &resp_head(status, body.len())).await;
                    if !body.is_empty() {
                        send_frame(write, id, &Frame::RespBody(body)).await;
                    }
                    // The response end, then the `DONE`: each waits for its own
                    // permit, so the two frames land wherever the test puts
                    // them on the paused clock.
                    wait_gate(gate).await;
                    match cost {
                        Some(cost) => send_frame(write, id, &Frame::RespEndCost { cost }).await,
                        None => send_frame(write, id, &Frame::RespEnd).await,
                    }
                    wait_gate(gate).await;
                    send_frame(write, id, &Frame::Done { outcome }).await;
                }
            }
            Script::RawDone { status, code } => {
                if head {
                    let (status, code) = (*status, *code);
                    send_frame(write, id, &resp_head(status, 0)).await;
                    send_raw_done(write, id, code).await;
                }
            }
            Script::LateDone { outcome, gate } => {
                if head {
                    let outcome = *outcome;
                    // Wait for this request's permit, then report the thread's
                    // end with no response of its own: the scheduler answered,
                    // the view only finishes.
                    if let Ok(permit) = gate.clone().acquire_owned().await {
                        permit.forget();
                    }
                    send_frame(write, id, &Frame::Done { outcome }).await;
                }
            }
            Script::SilentThenExit { answer, gate } => {
                if head {
                    gate.notified().await;
                    if let Some((status, cost, outcome)) = *answer {
                        send_frame(write, id, &resp_head(status, 0)).await;
                        send_frame(write, id, &Frame::RespEndCost { cost }).await;
                        send_frame(write, id, &Frame::Done { outcome }).await;
                    }
                    return Step::Close;
                }
            }
            Script::Deaf { window } => {
                if head {
                    // Hand out credit and then never read again: the process is
                    // alive, it is simply not keeping up.
                    let window = *window;
                    send_frame(write, id, &Frame::Window { bytes: window }).await;
                    std::future::pending::<()>().await;
                }
            }
        }
        Step::Continue
    }

    /// Waits for a permit, for the scripts that hold requests.
    async fn permit(&self) -> Option<tokio::sync::OwnedSemaphorePermit> {
        match self {
            Script::Hold { gate, .. }
            | Script::HeldCost { gate, .. }
            | Script::Spin { gate, .. }
            | Script::CostThenEnd { gate, .. }
            | Script::StreamsKernelTotal { gate } => gate.clone().acquire_owned().await.ok(),
            _ => std::future::pending().await,
        }
    }

    /// The CPU the process behind the view has spent, read from `/proc` now, for
    /// the one script that streams its own kernel total.
    fn kernel_total(&self, pid: u32) -> Option<u64> {
        match self {
            Script::StreamsKernelTotal { .. } => {
                blastit_sys::process_cpu(pid).ok().map(|cpu| cpu.cpu_ns)
            }
            _ => None,
        }
    }

    /// The body a held request is answered with.
    fn hold_body(&self) -> Vec<u8> {
        match self {
            Script::Hold { body, .. }
            | Script::HeldCost { body, .. }
            | Script::Spin { body, .. } => body.clone(),
            _ => Vec::new(),
        }
    }

    /// The CPU a spinner reports before a held request's answer, when it is one.
    fn hold_spin(&self, held: Duration) -> Option<u64> {
        match self {
            Script::Spin { extra, .. } => Some(spin_cpu(held, *extra)),
            Script::CostThenEnd { streamed, .. } => Some(*streamed),
            _ => None,
        }
    }

    /// The cost a held request is answered with, when the script reports one.
    fn hold_cost(&self) -> Option<RequestCost> {
        match self {
            Script::HeldCost { cost, .. } => Some(*cost),
            Script::CostThenEnd { end_cpu, .. } => Some(RequestCost::new(0, Some(*end_cpu))),
            _ => None,
        }
    }
}

/// Writes a head, body and a cost-reporting end, plus `DONE` when asked (D5).
async fn answer_with_cost(
    write: &mut tokio::net::unix::OwnedWriteHalf,
    id: u32,
    body: &[u8],
    cost: RequestCost,
    done: bool,
) {
    send_frame(write, id, &resp_head(200, body.len())).await;
    if !body.is_empty() {
        send_frame(write, id, &Frame::RespBody(body.to_vec())).await;
    }
    send_frame(write, id, &Frame::RespEndCost { cost }).await;
    if done {
        send_frame(
            write,
            id,
            &Frame::Done {
                outcome: DoneOutcome::Completed,
            },
        )
        .await;
    }
}

/// Writes a head, body and end, plus `DONE` when asked.
async fn answer(write: &mut tokio::net::unix::OwnedWriteHalf, id: u32, body: &[u8], done: bool) {
    send_frame(write, id, &resp_head(200, body.len())).await;
    if !body.is_empty() {
        send_frame(write, id, &Frame::RespBody(body.to_vec())).await;
    }
    send_frame(write, id, &Frame::RespEnd).await;
    if done {
        send_frame(
            write,
            id,
            &Frame::Done {
                outcome: DoneOutcome::Completed,
            },
        )
        .await;
    }
}

/// The CPU a spinner that was held for `held` reports, plus `extra`, in
/// nanoseconds (saturating).
fn spin_cpu(held: Duration, extra: Duration) -> u64 {
    u64::try_from((held + extra).as_nanos()).unwrap_or(u64::MAX)
}

/// A `200` response head with a `Content-Length`.
pub fn resp_head(status: u16, length: usize) -> Frame {
    Frame::RespHead(RespHead {
        status,
        reason: Vec::new(),
        headers: vec![(b"Content-Length".to_vec(), length.to_string().into_bytes())],
    })
}

/// Writes one frame, ignoring a peer that has gone away.
async fn send_frame(write: &mut tokio::net::unix::OwnedWriteHalf, id: u32, frame: &Frame) {
    let mut wire = Vec::new();
    if Limits::default().encode(frame, id, &mut wire).is_err() {
        return;
    }
    let _ = write.write_all(&wire).await;
}

/// Waits for one permit from `gate`, when the script has one, and consumes it.
async fn wait_gate(gate: &Option<Arc<Semaphore>>) {
    if let Some(gate) = gate
        && let Ok(permit) = gate.clone().acquire_owned().await
    {
        permit.forget();
    }
}

/// Writes a `DONE` frame with a raw outcome byte, which the typed encoder
/// refuses.
///
/// A `DONE` is `u32 length | u8 type | u32 id | u8 outcome`, so an outcome this
/// build does not define is one byte the scheduler's decoder must reject
/// instead of guessing at.
async fn send_raw_done(write: &mut tokio::net::unix::OwnedWriteHalf, id: u32, code: u8) {
    let mut wire = Vec::new();
    let length = MIN_LENGTH + 1;
    wire.extend_from_slice(&length.to_le_bytes());
    wire.push(TypeCode::Done.code());
    wire.extend_from_slice(&id.to_le_bytes());
    wire.push(code);
    let _ = write.write_all(&wire).await;
}

/// A request head for `method` and `target`.
pub fn head(method: &str, target: &str) -> ReqHead {
    ReqHead {
        method: method.as_bytes().to_vec(),
        target: target.as_bytes().to_vec(),
        headers: vec![(b"Host".to_vec(), b"example.com".to_vec())],
        remote_addr: "203.0.113.7:41234".to_string(),
        scheme: Scheme::Http,
        server_name: "example.com".to_string(),
        server_port: 80,
        peer_addr: "203.0.113.7:41234".to_string(),
    }
}

/// A request head whose socket peer is `peer`.
///
/// The peer is what the client-IP trust decision and the fair queue's outer
/// flow are made on (D5), so a test that wants a header believed says where
/// the request came from.
pub fn head_from(method: &str, target: &str, peer: &str, forwarded: Option<&str>) -> ReqHead {
    let mut head = head(method, target);
    head.peer_addr = peer.to_string();
    head.remote_addr = peer.to_string();
    if let Some(value) = forwarded {
        head.headers
            .push((b"X-Forwarded-For".to_vec(), value.as_bytes().to_vec()));
    }
    head
}

/// The status of a response's first head frame.
pub fn status_of(frames: &[Frame]) -> u16 {
    match frames.first() {
        Some(Frame::RespHead(head)) => head.status,
        Some(Frame::RespAbort { .. }) => 0,
        other => panic!("no response head: {other:?}"),
    }
}

/// The body bytes of a response.
pub fn body_of(frames: &[Frame]) -> Vec<u8> {
    frames
        .iter()
        .filter_map(|frame| match frame {
            Frame::RespBody(body) => Some(body.clone()),
            _ => None,
        })
        .flatten()
        .collect()
}

/// Whether the frames end with a `RESP_END`, with or without a cost report.
pub fn ended(frames: &[Frame]) -> bool {
    matches!(
        frames.last(),
        Some(Frame::RespEnd | Frame::RespEndCost { .. })
    )
}

/// Whether the frames end with a `RESP_ABORT`.
pub fn aborted(frames: &[Frame]) -> bool {
    matches!(frames.last(), Some(Frame::RespAbort { .. }))
}

/// A one-view `Blastfile` source line: `view <name> regex '<path>'`.
///
/// The pattern is the v1 regex verbatim, so a suite states the path rule it
/// always did and the one parser compiles it (§8.1).
pub fn route(name: &str, path: &str) -> String {
    format!("view {name} regex '{path}' {{}}\n")
}

/// Waits until a view holds a request, and gives back that request's id.
pub fn view_request_id(log: &Log, route: usize) -> Option<u32> {
    log.request_ids(route).first().copied()
}
