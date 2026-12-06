//! The in-process world the scheduler tests run in.
//!
//! Nothing here forks: a fake init answers `SPAWN` with a real `socketpair`
//! end, and a fake view task on the other end plays a script. The fake client
//! speaks frames on `http.chan` directly. That is the whole of blastit as far
//! as the scheduler can tell, which is exactly what these tests need.

// Each test binary uses a different subset of this module, so `dead_code` is
// allowed here. Nothing in it is unused by every binary.
#![allow(dead_code)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{HashMap, VecDeque};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use blastit_events::Event;
use blastit_frame::{
    Ctl, Decoder, DoneOutcome, ExitStatus, Frame, INITIAL_WINDOW, Limits, RawFrame, ReqHead,
    RequestCost, RespHead, Scheme,
};
use blastit_manifest::{Manifest, RoutingTable, UidLayout};
use blastit_scheduler::{
    CtlChannel, Emit, FairConfig, SchedulerConfig, SchedulerError, routes_from_manifest, run,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::{Semaphore, mpsc};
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
    /// `READY`, then silence.
    Silent,
    /// `READY`, then holds every request until it is granted a permit.
    Hold { body: Vec<u8>, gate: Arc<Semaphore> },
    /// `READY`, then a `200` with `body`, a `RESP_END_COST` reporting `cost`
    /// and a `DONE` (D5): what the fair-queuing tests need to say how much a
    /// request cost the view.
    Cost { body: Vec<u8>, cost: RequestCost },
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
    /// A streaming view (ADR-0018 point 7(3)): each request is held until `gate`
    /// grants a permit. The view then sends `cost_ns` of CPU as a `COST`, opens a
    /// response, and keeps it open. When the scheduler cancels it, the view sends
    /// `late_cost_ns` more CPU as a `COST` and then `DONE { Aborted }`.
    Stream {
        cost_ns: u64,
        late_cost_ns: u64,
        gate: Arc<Semaphore>,
    },
    /// A websocket view (ADR-0018 point 8): on `WS_CONNECT` it sends
    /// `on_connect`, on each `WS_RECV` it sends `on_recv`, and on `WS_DISCONNECT`
    /// it sends `on_disconnect` and then `DONE`.
    Ws {
        /// Frames sent after `WS_CONNECT`.
        on_connect: Vec<Frame>,
        /// Frames sent after `WS_CONNECT`, encoded as `(type code, payload)` so a
        /// test can send bytes the codec itself refuses to encode.
        raw_on_connect: Vec<(u8, Vec<u8>)>,
        /// Frames sent for each `WS_RECV`.
        on_recv: Vec<Frame>,
        /// Frames sent for `WS_DISCONNECT`, before its `DONE` if `done_on_disconnect`.
        on_disconnect: Vec<Frame>,
        /// Whether `WS_DISCONNECT` is answered with `DONE` (set `false` to keep
        /// the stream open on the scheduler's side).
        done_on_disconnect: bool,
        /// A gate the view waits on: each permit sends `on_gate` on the stream
        /// with the given id, which is how a test makes the view close on its own.
        gate: Option<(Arc<Semaphore>, u32)>,
        /// Frames sent when the gate opens.
        on_gate: Vec<Frame>,
    },
    /// A view that holds each request until `gate` grants a permit, then answers
    /// `500` and bails out of it (`DONE { Bailed }`), the shape a contained
    /// `exit()` leaves (ADR-0018, `R19`).
    BailOut { gate: Arc<Semaphore> },
    /// A websocket view that also answers plain requests (ADR-0018 points 6 and
    /// 8): it accepts each upgrade, sends `on_recv` for each `WS_RECV`, answers
    /// `DONE` to `WS_DISCONNECT`, and answers every request with `200` and `body`.
    /// `on_disconnect` is sent before that `DONE`.
    WsAndHttp {
        /// Frames sent for each `WS_RECV`.
        on_recv: Vec<Frame>,
        /// Frames sent for `WS_DISCONNECT`, before its `DONE`.
        on_disconnect: Vec<Frame>,
        /// The body every request is answered with.
        body: Vec<u8>,
    },
}

impl Script {
    /// Whether the view waits on a gate that is not a held request.
    fn gated(&self) -> bool {
        matches!(self, Script::Ws { gate: Some(_), .. })
    }
}

/// What a script wants the view task to do after handling a frame.
enum Step {
    /// Keep reading.
    Continue,
    /// Hold this request until the gate grants a permit.
    Hold(u32),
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
    /// it bailed out. Its CPU total is what the view's unowned budget holds.
    Burn,
    /// Sleeps until a line arrives on its stdin, then spends CPU and exits: a
    /// view that burns while idle, after its last request closed (ADR-0018
    /// point 7's unowned CPU). See [`World::tell_to_burn`].
    BurnWhenTold,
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
    /// Request-body bytes this client may still send per stream.
    upload: HashMap<u32, u32>,
    /// Every `WINDOW` the scheduler sent, as `(stream, bytes)`, in arrival order.
    pub grants: Vec<(u32, u32)>,
}

/// What the test client queues for [`writer_task`].
enum Outgoing {
    /// Bytes to write, already encoded.
    Bytes(Vec<u8>),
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
            upload: HashMap::new(),
            grants: Vec::new(),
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
                self.grants.push((id, bytes));
                let credit = self.upload.entry(id).or_insert(INITIAL_WINDOW);
                *credit = credit.saturating_add(bytes);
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
        // The writer task is gone only once the scheduler's end is too, and the
        // next read of `http.chan` shows that, so a failed send needs no action.
        let _ = self.to_send.send(Outgoing::Bytes(bytes));
        tokio::task::yield_now().await;
    }

    /// Sends a request head, which is what starts a stream's credit.
    pub async fn send_head(&mut self, id: u32, head: ReqHead) {
        self.upload.entry(id).or_insert(INITIAL_WINDOW);
        self.send(id, &Frame::ReqHead(head)).await;
    }

    /// Writes a body, chunked, under the credit the scheduler granted.
    pub async fn send_body(&mut self, id: u32, body: &[u8]) {
        let mut offset = 0;
        let mut reads = 0;
        while offset < body.len() {
            self.poll();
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
        }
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

    /// Writes whatever the scheduler sent, without waiting.
    pub fn poll(&mut self) {
        let mut buf = [0u8; 8192];
        loop {
            match self.stream.try_read(&mut buf) {
                Ok(0) => return,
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

    /// The next frame the scheduler sent on stream `id`, once it arrives.
    pub async fn next_frame(&mut self, id: u32) -> Frame {
        for _ in 0..SPIN_BUDGET {
            self.poll();
            if let Some(index) = self.inbox.iter().position(|(stream, _)| *stream == id) {
                let (_, frame) = self.inbox.remove(index).expect("the index is in range");
                return frame;
            }
            tokio::task::yield_now().await;
        }
        panic!("no frame for stream {id}; inbox holds {:?}", self.inbox);
    }

    /// Whether the scheduler has sent anything else on stream `id` that is still
    /// waiting to be read.
    pub fn has_frame(&mut self, id: u32) -> bool {
        self.poll();
        self.inbox.iter().any(|(stream, _)| *stream == id)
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
}

/// The scheduler, its fake peers, and everything they recorded.
pub struct World {
    pub http: Http,
    pub events: Arc<Mutex<Vec<Event>>>,
    pub log: Arc<Mutex<Log>>,
    /// The scheduler's future.
    run: Option<JoinHandle<Result<(), SchedulerError>>>,
    /// The fake init's end of `ctl.chan`, for [`World::ctl_send`].
    to_scheduler: mpsc::UnboundedSender<(Ctl, Option<OwnedFd>)>,
}

/// The knobs a test turns before [`World::start`].
pub struct Options {
    pub cfg: SchedulerConfig,
    /// The `Blastfile` the world boots, as a user would write it.
    pub manifest: String,
    pub scripts: Arc<Mutex<HashMap<usize, Script>>>,
    pub exit_on_retire: bool,
    /// What the real process behind each fake view does ([`ViewProcess`]).
    pub view_process: ViewProcess,
    /// How long each fake view waits before it sends `READY`: the app's own
    /// start-up, which the scheduler must not mistake for a dead view.
    pub ready_after: Duration,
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
            view_process: ViewProcess::Idle,
            ready_after: Duration::ZERO,
        }
    }

    /// Holds every fake view's `READY` back by `delay` (see
    /// [`Options::ready_after`]).
    pub fn ready_after(mut self, delay: Duration) -> Self {
        self.ready_after = delay;
        self
    }

    /// Replaces the manifest with a `Blastfile`, read by the product's one
    /// parser ([`Manifest::from_blastfile_str`]).
    pub fn blastfile(mut self, source: &str) -> Self {
        self.manifest = source.to_string();
        self
    }

    /// One worker and a queue no test's clock advance can time out: the shape
    /// every fair-queuing suite starts from.
    pub fn one_worker(mut self) -> Self {
        self.cfg.max_workers = 1;
        self.cfg.queue_size = 256;
        self.cfg.queue_timeout = Duration::from_secs(3600);
        self.cfg.request_timeout = Duration::from_secs(3600);
        self
    }

    /// [`Options::one_worker`] with fair queuing on: a 1 ms quantum and a 5 s
    /// debt ceiling.
    pub fn fair_queued(mut self) -> Self {
        self.cfg.fair_queuing = true;
        self.cfg.fair = FairConfig {
            quantum: Duration::from_millis(1),
            max_debt: Duration::from_secs(5),
            ..FairConfig::default()
        };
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
}

/// Starts the real process a fake view stands for.
pub fn spawn_process(kind: ViewProcess) -> Child {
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
        ViewProcess::BurnWhenTold => {
            let mut command = Command::new("sh");
            command
                .arg("-c")
                .arg("read go; i=0; while [ $i -lt 3000000 ]; do i=$((i+1)); done");
            command
        }
    };
    let stdin = if kind == ViewProcess::BurnWhenTold {
        Stdio::piped()
    } else {
        Stdio::null()
    };
    command
        .stdin(stdin)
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
        let routes = routes_from_manifest(&manifest, &UidLayout::default());
        // The mounts are the file's, not a route's (§9.2): the real boot hands
        // them over beside the route table, so the fake one does too.
        let mut cfg = options.cfg.clone();
        cfg.mounts = manifest.mounts().to_vec();
        let (scheduler_end, client_end) = UnixStream::pair().expect("http socketpair");
        let (to_init, mut from_scheduler) = mpsc::unbounded_channel::<Ctl>();
        let (to_scheduler, from_init) = mpsc::unbounded_channel::<(Ctl, Option<OwnedFd>)>();
        let test_ctl = to_scheduler.clone();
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
        let view_process = options.view_process;
        let ready_after = options.ready_after;
        let init_log = log.clone();
        tokio::spawn(async move {
            loop {
                let message = from_scheduler.recv().await;
                let Some(message) = message else { break };
                match message {
                    Ctl::Spawn { route } => {
                        let route = route as usize;
                        let script = scripts
                            .lock()
                            .expect("scripts lock")
                            .get(&route)
                            .cloned()
                            .unwrap_or(Script::Answer {
                                body: b"hello".to_vec(),
                            });
                        // The view's pid is a real process's, so `/proc` answers
                        // for it.
                        let child = spawn_process(view_process);
                        let pid = child.id();
                        init_log
                            .lock()
                            .expect("log lock")
                            .processes
                            .push((pid, child));
                        let (for_scheduler, for_view) =
                            UnixStream::pair().expect("view socketpair");
                        init_log.lock().expect("log lock").spawns.push(route);
                        init_log.lock().expect("log lock").pids.push((route, pid));
                        let handle = tokio::spawn(view_task(
                            route,
                            pid,
                            for_view,
                            script,
                            init_log.clone(),
                            ready_after,
                        ));
                        init_log
                            .lock()
                            .expect("log lock")
                            .handles
                            .push((route, pid, handle));
                        let std_stream: StdUnixStream =
                            for_scheduler.into_std().expect("std UnixStream");
                        let fd: OwnedFd = std_stream.into();
                        send_spawned(&to_scheduler, &init_log, route, pid, fd);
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
            http: Http::new(client_end),
            events,
            log: view_log,
            run: Some(run),
            to_scheduler: test_ctl,
        }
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

    /// Sends `message` to the scheduler on `ctl.chan`, as init would: a
    /// [`Ctl::Drain`] is what a reload cycle or a shutdown sends.
    pub fn ctl_send(&self, message: Ctl) {
        let _ = self.to_scheduler.send((message, None));
    }

    /// Makes the [`ViewProcess::BurnWhenTold`] process `pid` spend its CPU, by
    /// writing the line its script reads from stdin.
    pub fn tell_to_burn(&self, pid: u32) {
        use std::io::Write as _;
        let mut log = self.log.lock().expect("log lock");
        let (_, child) = log
            .processes
            .iter_mut()
            .find(|(seen, _)| *seen == pid)
            .expect("the view's process");
        child
            .stdin
            .as_mut()
            .expect("a piped stdin")
            .write_all(b"go\n")
            .expect("the process reads its stdin");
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

    /// The CPU the request event for `path` charged, in nanoseconds.
    pub fn cost_of(&self, path: &str) -> u64 {
        self.event_by_path(path)
            .unwrap_or_else(|| panic!("no request event for {path}"))
            .cost_ns()
    }

    /// The target of every request the views were handed, in dispatch order.
    pub fn dispatched_targets(&self) -> Vec<String> {
        self.log
            .lock()
            .expect("log lock")
            .received
            .iter()
            .filter_map(|(_, _, frame)| match frame {
                Frame::ReqHead(head) => Some(String::from_utf8_lossy(&head.target).into_owned()),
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
    ready_after: Duration,
) {
    let (mut read, mut write) = stream.into_split();
    let mut decoder = Decoder::new(Limits::default());
    let mut buf = vec![0u8; 8192];
    // Each held request with the instant it arrived: a spinner's CPU is the time
    // it was held.
    let mut pending: VecDeque<(u32, tokio::time::Instant)> = VecDeque::new();
    // The app's own start-up: the view is not `READY` until it has run.
    if !ready_after.is_zero() {
        tokio::time::sleep(ready_after).await;
    }
    send_frame(&mut write, 0, &Frame::Ready).await;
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
            permit = script.permit(), if !pending.is_empty() || script.gated() => {
                let Some(permit) = permit else { break };
                // A websocket gate that opens with no held request sends its frames.
                if let (true, Script::Ws { gate: Some((_, id)), on_gate, .. }) = (pending.is_empty(), &script) {
                    permit.forget();
                    for frame in on_gate.clone() {
                        send_frame(&mut write, *id, &frame).await;
                    }
                } else if let Script::Stream { cost_ns, .. } = &script {
                    // A streaming view opens its response on the grant, and keeps it open.
                    if let Some((id, _)) = pending.pop_front() {
                        permit.forget();
                        open_stream(&mut write, id, *cost_ns).await;
                    }
                } else if let Script::BailOut { .. } = &script {
                    if let Some((id, _)) = pending.pop_front() {
                        permit.forget();
                        bail_out(&mut write, id).await;
                    }
                } else if let Some((id, since)) = pending.pop_front() {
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

/// How long a burning child may take to finish its CPU. Its CPU is fixed, but
/// its wall time grows with the load on the host, so this bound is generous.
const FINISH_WAIT: Duration = Duration::from_secs(120);

/// The poll step of [`wait_until_finished`].
const FINISH_POLL: Duration = Duration::from_millis(10);

/// The state letter of `pid` in `/proc/<pid>/stat` (`R` running, `S` sleeping,
/// `Z` exited and not yet reaped), or `None` once the process is gone.
fn proc_state(pid: u32) -> Option<char> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let end = stat.rfind(')')?;
    stat[end + 1..].trim_start().chars().next()
}

/// Waits in real time until the process `pid` has finished spending CPU, which
/// is when it is a zombie: its counters stay in `/proc` and nothing else changes
/// them. A process that vanishes first has no counters left, so that fails at
/// once. Panics with the pid and the last state read if the bound passes.
pub fn wait_until_finished(pid: u32) {
    let deadline = Instant::now() + FINISH_WAIT;
    let mut last = None;
    loop {
        match proc_state(pid) {
            Some('Z') => return,
            Some(state) => last = Some(state),
            None => panic!("process {pid} vanished before it finished (last state {last:?})"),
        }
        assert!(
            Instant::now() < deadline,
            "process {pid} never finished within {FINISH_WAIT:?} (last state {last:?}: R running, S sleeping, D disk wait)"
        );
        std::thread::sleep(FINISH_POLL);
    }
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
            Script::Ws {
                on_connect,
                raw_on_connect,
                on_recv,
                on_disconnect,
                done_on_disconnect,
                ..
            } => match frame {
                Frame::WsConnect { .. } => {
                    for frame in on_connect.clone() {
                        send_frame(write, id, &frame).await;
                    }
                    for (ty, payload) in raw_on_connect.clone() {
                        send_raw(write, id, ty, payload).await;
                    }
                }
                Frame::WsRecv(_) => {
                    for frame in on_recv.clone() {
                        send_frame(write, id, &frame).await;
                    }
                }
                Frame::WsDisconnect { .. } => {
                    for frame in on_disconnect.clone() {
                        send_frame(write, id, &frame).await;
                    }
                    if *done_on_disconnect {
                        let done = Frame::Done {
                            outcome: DoneOutcome::Completed,
                        };
                        send_frame(write, id, &done).await;
                    }
                }
                _ => {}
            },
            Script::Stream { late_cost_ns, .. } => {
                if head {
                    return Step::Hold(id);
                }
                if matches!(frame, Frame::Cancel) {
                    let late = *late_cost_ns;
                    if late > 0 {
                        send_frame(write, id, &Frame::Cost { cpu_ns: late }).await;
                    }
                    let done = Frame::Done {
                        outcome: DoneOutcome::Aborted,
                    };
                    send_frame(write, id, &done).await;
                }
            }
            Script::BailOut { .. } => {
                if head {
                    return Step::Hold(id);
                }
            }
            Script::Raw { frames } => {
                if head {
                    for frame in frames.clone() {
                        send_frame(write, id, &frame).await;
                    }
                }
            }
            Script::WsAndHttp {
                on_recv,
                on_disconnect,
                body,
            } => match frame {
                Frame::WsConnect { .. } => {
                    let accept = Frame::WsAccept {
                        subprotocol: String::new(),
                        headers: Vec::new(),
                    };
                    send_frame(write, id, &accept).await;
                }
                Frame::WsRecv(_) => {
                    for frame in on_recv.clone() {
                        send_frame(write, id, &frame).await;
                    }
                }
                Frame::WsDisconnect { .. } => {
                    for frame in on_disconnect.clone() {
                        send_frame(write, id, &frame).await;
                    }
                    let done = Frame::Done {
                        outcome: DoneOutcome::Completed,
                    };
                    send_frame(write, id, &done).await;
                }
                Frame::ReqHead(_) => answer(write, id, body, true).await,
                _ => {}
            },
        }
        Step::Continue
    }

    /// Waits for a permit, for the scripts that hold requests.
    async fn permit(&self) -> Option<tokio::sync::OwnedSemaphorePermit> {
        match self {
            Script::Hold { gate, .. }
            | Script::Spin { gate, .. }
            | Script::CostThenEnd { gate, .. }
            | Script::Stream { gate, .. }
            | Script::StreamsKernelTotal { gate }
            | Script::BailOut { gate } => gate.clone().acquire_owned().await.ok(),
            Script::Ws {
                gate: Some((gate, _)),
                ..
            } => gate.clone().acquire_owned().await.ok(),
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
            Script::Hold { body, .. } | Script::Spin { body, .. } => body.clone(),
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
            Script::CostThenEnd { end_cpu, .. } => Some(RequestCost::new(0, Some(*end_cpu))),
            _ => None,
        }
    }
}

/// Answers `500` and bails out of it: a head, then `DONE { Bailed }`, the shape a
/// contained `exit()` leaves (ADR-0018, `R19`).
async fn bail_out(write: &mut tokio::net::unix::OwnedWriteHalf, id: u32) {
    send_frame(write, id, &resp_head(500, 0)).await;
    let done = Frame::Done {
        outcome: DoneOutcome::Bailed,
    };
    send_frame(write, id, &done).await;
}

/// Opens a streamed response for `id`: its CPU as a `COST`, a head with no length
/// and one body chunk. Nothing ends it: the scheduler does (see [`Script::Stream`]).
async fn open_stream(write: &mut tokio::net::unix::OwnedWriteHalf, id: u32, cost_ns: u64) {
    send_frame(write, id, &Frame::Cost { cpu_ns: cost_ns }).await;
    let head = RespHead {
        status: 200,
        reason: Vec::new(),
        headers: Vec::new(),
    };
    send_frame(write, id, &Frame::RespHead(head)).await;
    send_frame(write, id, &Frame::RespBody(b"part\n".to_vec())).await;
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
///
/// A view may encode a frame larger than the scheduler reads (the limit is the
/// scheduler's, not the view's), so the view side encodes against a larger
/// limit: an oversized frame then reaches the scheduler and is refused there.
async fn send_frame(write: &mut tokio::net::unix::OwnedWriteHalf, id: u32, frame: &Frame) {
    let mut wire = Vec::new();
    let Ok(limits) = Limits::new(4 << 20) else {
        return;
    };
    if limits.encode(frame, id, &mut wire).is_err() {
        return;
    }
    let _ = write.write_all(&wire).await;
}

/// Writes one frame of any type code and payload, encoded as the view would
/// send it. The codec's own checks are not run, so a test can send bytes the
/// scheduler must refuse.
async fn send_raw(write: &mut tokio::net::unix::OwnedWriteHalf, id: u32, ty: u8, payload: Vec<u8>) {
    let mut wire = Vec::new();
    let Ok(limits) = Limits::new(4 << 20) else {
        return;
    };
    if RawFrame::new(ty, id, payload)
        .encode(&limits, &mut wire)
        .is_err()
    {
        return;
    }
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

/// Sends one `GET` for `path` from `peer` as stream `stream`, with no body.
pub async fn get(world: &mut World, stream: u32, peer: &str, path: &str) {
    world
        .http
        .send_request(stream, head_from("GET", path, peer, None), b"")
        .await;
}

/// Lets the scheduler read everything the client sent.
pub async fn settle() {
    for _ in 0..512 {
        tokio::task::yield_now().await;
    }
}
