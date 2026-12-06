//! The kernel total (ADR-0018 point 7, `R19`) over real sockets and real
//! processes: every fake view stands for a live child, so `/proc/<pid>/stat` is
//! read for real.
//!
//! TESTING_PLAN story (`TESTING_PLAN.md` line 98): noisy neighbours cannot starve
//! others. A close pays the CPU its view reported for its request, so a client is
//! never billed for CPU its view spent for nobody. The rest of the process's
//! kernel total is the view's own unowned budget (ADR-0018 point 7).
//!
//! What is covered: a bailed-out view that never reports pays its kernel total
//! (the one close that does, since its view is retired right after); a view that
//! streams its whole kernel total pays it exactly once; an under-reporting view
//! pays only what it reports, and its kernel total stays unowned; a quiet view
//! pays nothing; a view whose process is gone fails closed to the wall time it
//! held; a request no view ever saw is charged nothing; and a pid's start time
//! tells one process from the next one that reuses it.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::process::Child;
use std::sync::Arc;
use std::time::Duration;

use blastit_frame::{DoneOutcome, Frame, RequestCost};
use blastit_testkit::{child, proc, wait};
use common::{Options, Script, ViewProcess, World, get, head_from, resp_head, spawn_process};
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
    let mut options = Options::new()
        .blastfile(APP)
        .script(0, script)
        .one_worker()
        .fair_queued();
    options.view_process = process;
    options.cfg.eager_spawn = eager;
    options
}

/// The pid of the view process the fake init started `index`-th.
fn pid_of(world: &World, index: usize) -> u32 {
    world.log.lock().expect("log lock").pids[index].1
}

#[tokio::test(start_paused = true)]
async fn a_view_that_burns_cpu_and_bails_out_pays_its_unpaid_kernel_total() {
    // The view bails out of a `500` it answered, and never sends a COST or an
    // end report. A bailout is the one close that pays the kernel total its flows
    // have not paid: the view is retired right after it, so that CPU could never be
    // recycled from its unowned budget.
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
    proc::wait_until_finished(pid, wait::PATIENCE);
    let kernel = blastit_sys::process_cpu(pid)
        .expect("the finished process's CPU")
        .cpu_ns;
    assert!(kernel > 0, "the burning view spent no measurable CPU");

    get(&mut world, 1, CLIENT, "/burn").await;
    world.until(|w| w.event_by_path("/burn").is_some()).await;
    assert_eq!(
        world.cost_of("/burn"),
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
    proc::wait_until_finished(pid, wait::PATIENCE);

    get(&mut world, 1, CLIENT, "/stream").await;
    world.until(|w| !w.dispatched_targets().is_empty()).await;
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
        world.cost_of("/stream"),
        kernel,
        "the kernel total was charged again at the close after it streamed"
    );
}

#[tokio::test(start_paused = true)]
async fn an_under_reporting_view_pays_only_what_it_reports_and_its_kernel_total_stays_unowned() {
    // Two requests on the same burning view, each reporting `0` ns of CPU. The
    // process spent its whole kernel total without a flow asking for it: that CPU
    // is the view's unowned budget (ADR-0018 point 7), not a client's bill. Both
    // closes pay what the view reported, and neither pays the total. (Before the
    // unowned budget, the first close paid the whole total.)
    let lying = Script::Cost {
        body: b"ok".to_vec(),
        cost: RequestCost::new(0, Some(0)),
    };
    let mut world = World::start(options(lying, ViewProcess::Burn, true));
    world
        .until(|w| !w.log.lock().unwrap().pids.is_empty())
        .await;
    let pid = pid_of(&world, 0);
    proc::wait_until_finished(pid, wait::PATIENCE);
    let kernel = blastit_sys::process_cpu(pid)
        .expect("the finished process's CPU")
        .cpu_ns;
    assert!(kernel > 0, "the burning view spent no measurable CPU");

    get(&mut world, 1, CLIENT, "/first").await;
    world.until(|w| w.event_by_path("/first").is_some()).await;
    get(&mut world, 2, CLIENT, "/second").await;
    world.until(|w| w.event_by_path("/second").is_some()).await;

    assert_eq!(
        world.cost_of("/first"),
        0,
        "the first close paid the view's kernel total, which the view did not report"
    );
    assert_eq!(
        world.cost_of("/second"),
        0,
        "a later close paid the view's kernel total"
    );
}

#[tokio::test(start_paused = true)]
async fn a_quiet_view_pays_nothing_from_its_kernel_total() {
    let answer = Script::Answer {
        body: b"ok".to_vec(),
    };
    let mut world = World::start(options(answer, ViewProcess::Idle, false));
    get(&mut world, 1, CLIENT, "/quiet").await;
    world.until(|w| w.event_by_path("/quiet").is_some()).await;
    assert!(
        world.cost_of("/quiet") < QUIET_CEILING_NS,
        "a view that spent no CPU was charged {} ns",
        world.cost_of("/quiet")
    );
}

#[tokio::test(start_paused = true)]
async fn a_view_that_streams_nothing_and_dies_fails_closed_to_its_wall_time() {
    // Each view is silent and then killed while it holds the request. Its `/proc`
    // entry is gone, so the close has no kernel total and charges the wall time
    // the request was in flight: a crash loop cannot make that free.
    let mut world = World::start(options(Script::Silent, ViewProcess::Idle, false));
    for (stream, (path, held)) in (1_u32..).zip([("/crash/1", 40_u64), ("/crash/2", 25)]) {
        get(&mut world, stream, CLIENT, path).await;
        world
            .until(|w| w.dispatched_targets().len() >= stream as usize)
            .await;
        let pid = pid_of(&world, stream as usize - 1);
        world.advance(Duration::from_millis(held)).await;
        world.stop_view(pid);
        world.until(|w| w.event_by_path(path).is_some()).await;
        assert_eq!(
            world.cost_of(path),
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
    assert_eq!(world.cost_of("/_blastit/health"), 0);
    assert!(
        world.log.lock().unwrap().pids.is_empty(),
        "the health check started a view process"
    );
}

/// Kills the real process `pid` and reaps it, and leaves its fake view task alive:
/// the view can still answer, but `/proc` no longer knows its pid.
fn kill_process(world: &World, pid: u32) {
    let mut log = world.log.lock().expect("log lock");
    let index = log
        .processes
        .iter()
        .position(|(seen, _)| *seen == pid)
        .expect("the view's process");
    let (_, mut child) = log.processes.swap_remove(index);
    child.kill().expect("the view's process can be killed");
    child::wait_or_kill(&mut child, wait::PATIENCE).expect("the view's process can be reaped");
}

#[tokio::test(start_paused = true)]
async fn a_bailed_out_request_whose_process_is_gone_is_charged_its_wall_time() {
    // The view holds its request, and then its process dies, so its kernel total is
    // unreadable. The view then answers `500` and bails out. A bailout pays the
    // kernel total its flows have not paid; with no total to read, the close falls
    // back to the wall time its request was in flight (`R19`), not to nothing.
    let gate = Arc::new(Semaphore::new(0));
    let script = Script::BailOut { gate: gate.clone() };
    let mut world = World::start(options(script, ViewProcess::Idle, false));
    get(&mut world, 1, CLIENT, "/bail").await;
    world.until(|w| !w.dispatched_targets().is_empty()).await;
    let pid = pid_of(&world, 0);
    kill_process(&world, pid);
    blastit_sys::process_cpu(pid).expect_err("a reaped process is still readable");

    world.advance(Duration::from_millis(25)).await;
    gate.add_permits(1);
    world.until(|w| w.event_by_path("/bail").is_some()).await;
    assert_eq!(
        world.cost_of("/bail"),
        25_000_000,
        "a bailed-out request whose process is gone was not charged its wall time"
    );
}

/// A real `sleep` that is killed and reaped when it goes out of scope.
struct Sleeper(Child);

impl Sleeper {
    fn start() -> Self {
        Self(spawn_process(ViewProcess::Idle))
    }
}

impl Drop for Sleeper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = child::wait_or_kill(&mut self.0, wait::PATIENCE);
    }
}

/// The kernel's start time tells a pid's process apart from the process that
/// reuses the pid later: the scheduler trusts a view's kernel total only while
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
