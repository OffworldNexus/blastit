//! The kernel floor (ADR-0018 point 7, `R19`) over real sockets and real
//! processes: every fake view stands for a live child, so `/proc/<pid>/stat` is
//! read for real.
//!
//! TESTING_PLAN story: enforcing fair queuing so slow views cannot starve fast
//! ones. A view that spends CPU pays the CPU its process spent, whether or not it
//! reports it, so it cannot buy its way past a quiet one by staying silent.
//!
//! What is covered: a bailed-out view that never reports pays its kernel total;
//! a view that streams its whole kernel total pays it exactly once; an
//! under-reporting view pays its total once across requests; a quiet view pays
//! nothing; a view whose process is gone fails closed to the wall time it held; a
//! request no view ever saw is charged nothing; and a pid's start time tells one
//! process from the next one that reuses it.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use blastit_frame::{DoneOutcome, Frame, RequestCost};
use blastit_scheduler::FairConfig;
use common::{Options, Script, ViewProcess, World, head_from, resp_head};
use tokio::sync::Semaphore;

/// One route for every request, so one view serves them all.
const APP: &str = "view app \"/*\" {}\n";
const CLIENT: &str = "198.51.100.1:5000";

/// A quiet process reads far below this: its counters move in 10 ms ticks, and
/// a burning one is well past it (see [`ViewProcess::Burn`]).
const QUIET_CEILING_NS: u64 = 50_000_000;

/// One worker, fair queuing on, and the given script and process kind. Eager
/// spawn starts the view before any request, so a test can let its process
/// finish first.
fn options(script: Script, process: ViewProcess, eager: bool) -> Options {
    let mut options = Options::new().blastfile(APP).script(0, script);
    options.view_process = process;
    options.cfg.max_workers = 1;
    options.cfg.queue_size = 256;
    options.cfg.queue_timeout = Duration::from_secs(3600);
    options.cfg.request_timeout = Duration::from_secs(3600);
    options.cfg.eager_spawn = eager;
    options.cfg.fair_queuing = true;
    options.cfg.fair = FairConfig {
        quantum: Duration::from_millis(1),
        max_debt: Duration::from_secs(5),
        ..FairConfig::default()
    };
    options
}

/// Sends one `GET` for `path` as stream `stream`.
async fn get(world: &mut World, stream: u32, path: &str) {
    world
        .http
        .send_request(stream, head_from("GET", path, CLIENT, None), b"")
        .await;
}

/// The pid of the view process the fake init started `index`-th.
fn pid_of(world: &World, index: usize) -> u32 {
    world.log.lock().expect("log lock").pids[index].1
}

/// Whether `pid` has exited and is not yet reaped: a zombie keeps its counters
/// in `/proc`, and nothing else changes them.
fn is_zombie(pid: u32) -> bool {
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    let Some(end) = stat.rfind(')') else {
        return false;
    };
    stat[end + 1..].trim_start().starts_with('Z')
}

/// Waits in real time for the view's process to finish spending CPU.
fn wait_until_finished(pid: u32) {
    for _ in 0..4_000 {
        if is_zombie(pid) {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("process {pid} never finished");
}

/// The CPU the request event for `path` charged, in nanoseconds.
fn cost_of(world: &World, path: &str) -> u64 {
    world
        .event_by_path(path)
        .unwrap_or_else(|| panic!("no request event for {path}"))
        .cost_ns()
}

/// How many requests the view has been handed so far.
fn dispatched(world: &World) -> usize {
    world
        .log
        .lock()
        .expect("log lock")
        .received
        .iter()
        .filter(|(_, _, frame)| matches!(frame, Frame::ReqHead(_)))
        .count()
}

#[tokio::test(start_paused = true)]
async fn a_view_that_burns_cpu_and_bails_out_pays_its_kernel_floor() {
    // The view bails out of a `500` it answered, and never sends a COST or an
    // end report: all the CPU it spent is its kernel floor.
    let bail = Script::Raw {
        frames: vec![
            resp_head(500, 0),
            Frame::Done {
                outcome: DoneOutcome::Bailed,
            },
        ],
    };
    let mut world = World::start(options(bail, ViewProcess::Burn, true));
    world
        .until(|w| !w.log.lock().unwrap().pids.is_empty())
        .await;
    let pid = pid_of(&world, 0);
    wait_until_finished(pid);
    let kernel = blastit_sys::process_cpu(pid)
        .expect("the finished process's CPU")
        .cpu_ns;
    assert!(kernel > 0, "the burning view spent no measurable CPU");

    get(&mut world, 1, "/burn").await;
    world.until(|w| w.event_by_path("/burn").is_some()).await;
    assert_eq!(
        cost_of(&world, "/burn"),
        kernel,
        "a bailed-out view that never reported was not charged its kernel total"
    );
}

#[tokio::test(start_paused = true)]
async fn a_burning_view_that_streams_its_kernel_total_pays_it_once() {
    // The view streams, as COST, the whole kernel total of its process, then
    // reports the same total at its end. The close must add nothing: the total is
    // charged once, not once as COST and again at the close.
    let gate = Arc::new(Semaphore::new(0));
    let script = Script::StreamsKernelTotal { gate: gate.clone() };
    let mut world = World::start(options(script, ViewProcess::Burn, true));
    world
        .until(|w| !w.log.lock().unwrap().pids.is_empty())
        .await;
    let pid = pid_of(&world, 0);
    wait_until_finished(pid);

    get(&mut world, 1, "/stream").await;
    world.until(|w| dispatched(w) >= 1).await;
    // Two seconds in flight, so the kernel total fits inside the wall time the
    // COST frame is capped by.
    world.advance(Duration::from_secs(2)).await;
    gate.add_permits(1);
    world.until(|w| w.event_by_path("/stream").is_some()).await;

    let kernel = blastit_sys::process_cpu(pid)
        .expect("the finished process's CPU")
        .cpu_ns;
    assert!(kernel > 0, "the burning view spent no measurable CPU");
    assert_eq!(
        cost_of(&world, "/stream"),
        kernel,
        "the kernel total was charged again at the close after it streamed"
    );
}

#[tokio::test(start_paused = true)]
async fn an_under_reporting_view_pays_its_kernel_total_exactly_once() {
    // Two requests on the same burning view, each reporting `0` ns of CPU: the
    // first close pays the whole kernel total, the second adds nothing.
    let lying = Script::Cost {
        body: b"ok".to_vec(),
        cost: RequestCost::new(0, Some(0)),
    };
    let mut world = World::start(options(lying, ViewProcess::Burn, true));
    world
        .until(|w| !w.log.lock().unwrap().pids.is_empty())
        .await;
    let pid = pid_of(&world, 0);
    wait_until_finished(pid);
    let kernel = blastit_sys::process_cpu(pid)
        .expect("the finished process's CPU")
        .cpu_ns;
    assert!(kernel > 0, "the burning view spent no measurable CPU");

    get(&mut world, 1, "/first").await;
    world.until(|w| w.event_by_path("/first").is_some()).await;
    get(&mut world, 2, "/second").await;
    world.until(|w| w.event_by_path("/second").is_some()).await;

    assert_eq!(cost_of(&world, "/first"), kernel, "the first close");
    assert_eq!(
        cost_of(&world, "/second"),
        0,
        "the same kernel total was charged twice"
    );
}

#[tokio::test(start_paused = true)]
async fn a_quiet_view_pays_nothing_from_the_kernel_floor() {
    let answer = Script::Answer {
        body: b"ok".to_vec(),
    };
    let mut world = World::start(options(answer, ViewProcess::Idle, false));
    get(&mut world, 1, "/quiet").await;
    world.until(|w| w.event_by_path("/quiet").is_some()).await;
    assert!(
        cost_of(&world, "/quiet") < QUIET_CEILING_NS,
        "a view that spent no CPU was charged {} ns",
        cost_of(&world, "/quiet")
    );
}

#[tokio::test(start_paused = true)]
async fn a_view_that_streams_nothing_and_dies_fails_closed_to_its_wall_time() {
    // Each view is silent and then killed while it holds the request. Its `/proc`
    // entry is gone, so the close has no kernel total and charges the wall time
    // the request was in flight: a crash loop cannot make that free.
    let mut world = World::start(options(Script::Silent, ViewProcess::Idle, false));
    for (stream, (path, held)) in (1_u32..).zip([("/crash/1", 40_u64), ("/crash/2", 25)]) {
        get(&mut world, stream, path).await;
        world.until(|w| dispatched(w) >= stream as usize).await;
        let pid = pid_of(&world, stream as usize - 1);
        world.advance(Duration::from_millis(held)).await;
        world.stop_view(pid);
        world.until(|w| w.event_by_path(path).is_some()).await;
        assert_eq!(
            cost_of(&world, path),
            held * 1_000_000,
            "{path} was not charged the wall time it held the request"
        );
        let gone = blastit_sys::process_cpu(pid).expect_err("a killed process is still readable");
        assert!(
            !gone.to_string().contains("/proc"),
            "the error names a path: {gone}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_request_no_view_ever_saw_is_charged_nothing() {
    // The health check is answered by the scheduler itself, with no view: it
    // holds no worker, so there is no CPU to charge.
    let answer = Script::Answer {
        body: b"ok".to_vec(),
    };
    let mut world = World::start(options(answer, ViewProcess::Idle, false));
    world
        .http
        .send_request(1, head_from("GET", "/_blastit/health", CLIENT, None), b"")
        .await;
    world
        .until(|w| w.event_by_path("/_blastit/health").is_some())
        .await;
    assert_eq!(cost_of(&world, "/_blastit/health"), 0);
    assert!(
        world.log.lock().unwrap().pids.is_empty(),
        "the health check started a view process"
    );
}

/// A real `sleep` that is killed and reaped when it goes out of scope.
struct Sleeper(Child);

impl Sleeper {
    fn start() -> Self {
        let child = Command::new("sleep")
            .arg("3600")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("a sleeping process");
        Self(child)
    }
}

impl Drop for Sleeper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The kernel's start time tells a pid's process apart from the process that
/// reuses the pid later: the scheduler trusts a view's kernel floor only while
/// its start time is the one recorded when the view became ready.
///
/// The scheduler's own comparison cannot be driven here, because forcing a
/// real pid to be reused needs the kernel's pid wrap-around. What the suite can
/// prove, on real processes, is what that comparison relies on: a process reads
/// the same start time on every read, and two processes started a tick apart
/// read different ones.
#[test]
fn a_start_time_tells_one_process_from_the_one_that_held_its_pid() {
    let first = Sleeper::start();
    let before = blastit_sys::process_cpu(first.0.id()).expect("a live process");
    let again = blastit_sys::process_cpu(first.0.id()).expect("a live process");
    assert_eq!(
        before.start_ticks, again.start_ticks,
        "one process reported two start times"
    );

    // A later process starts in a later clock tick (10 ms).
    std::thread::sleep(Duration::from_millis(50));
    let second = Sleeper::start();
    let other = blastit_sys::process_cpu(second.0.id()).expect("a live process");
    assert_ne!(
        before.start_ticks, other.start_ticks,
        "two processes share a start time"
    );
}
