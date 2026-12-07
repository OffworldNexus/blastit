//! `blastit_sys::fork` right after a joined thread (`#546`), over real forks.
//!
//! `harness = false` (see `Cargo.toml`): libtest runs every test on a thread, and
//! `fork` refuses a process with a second live thread, so this file is its own
//! runner and forks from the main thread.
//!
//! * `a_fork_right_after_a_joined_thread_is_allowed`: the shape of the stage-1
//!   load watchdog, a scoped thread spawned and joined, then a fork at once,
//!   repeated. A joined thread that `/proc/self/status` still lists is waited
//!   out, so every fork succeeds.
//! * `a_live_thread_is_still_refused_promptly`: a thread that is still running
//!   is refused with `NotSingleThreaded { threads: 2 }`, and the refusal comes
//!   within a bounded wait.

use std::process::ExitCode;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use blastit_sys::{Error, ExitStatus, Fork, Pid, fork};

/// How many fork-after-join rounds the first case makes.
const ROUNDS: usize = 200;

/// The longest a refusal may take. The settle wait is about a tenth of a second,
/// so this is far above it and far below a hang.
const REFUSED_WITHIN: Duration = Duration::from_secs(5);

type Case = (&'static str, fn() -> Result<(), String>);

const CASES: &[Case] = &[
    (
        "a_fork_right_after_a_joined_thread_is_allowed",
        a_fork_right_after_a_joined_thread_is_allowed,
    ),
    (
        "a_live_thread_is_still_refused_promptly",
        a_live_thread_is_still_refused_promptly,
    ),
];

fn main() -> ExitCode {
    let mut failed = 0;
    for (name, case) in CASES {
        match case() {
            Ok(()) => println!("ok   {name}"),
            Err(reason) => {
                println!("FAIL {name}: {reason}");
                failed += 1;
            }
        }
    }
    if failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Forks a child that exits with `0` at once, and gives the parent its pid.
fn fork_exiting_child() -> Result<Pid, String> {
    match fork().map_err(|err| format!("fork: {err}"))? {
        Fork::Parent(pid) => Ok(pid),
        Fork::Child => {
            // SAFETY: a forked test child must never run the harness again, and
            // `_exit` is async-signal-safe.
            unsafe { libc::_exit(0) }
        }
    }
}

/// Waits for `pid` and returns how it ended.
fn reap(pid: Pid) -> Result<ExitStatus, String> {
    let raw =
        rustix::process::Pid::from_raw(pid.as_raw()).ok_or("the child pid is not positive")?;
    let (_, status) = rustix::process::waitpid(Some(raw), rustix::process::WaitOptions::empty())
        .map_err(|err| format!("waitpid: {err}"))?
        .ok_or("the child did not end")?;
    ExitStatus::from_raw(status.as_raw())
        .ok_or_else(|| "the child ended without a status".to_owned())
}

fn a_fork_right_after_a_joined_thread_is_allowed() -> Result<(), String> {
    for round in 0..ROUNDS {
        // The load watchdog's shape: a thread is spawned and joined inside a scope,
        // and the process forks straight after the join.
        let joined = std::thread::scope(|scope| scope.spawn(|| {}).join());
        joined.map_err(|_| format!("round {round}: the thread panicked"))?;
        match reap(fork_exiting_child()?)? {
            ExitStatus::Code(0) => {}
            other => {
                return Err(format!(
                    "round {round}: the child ended with {other:?}, expected exit 0"
                ));
            }
        }
    }
    Ok(())
}

fn a_live_thread_is_still_refused_promptly() -> Result<(), String> {
    let (release, parked) = mpsc::channel::<()>();
    let (outcome, took) = std::thread::scope(|scope| {
        // Still running while the fork is attempted: it blocks until `release` is
        // dropped.
        scope.spawn(move || {
            let _ = parked.recv();
        });
        let started = Instant::now();
        let outcome = fork();
        let took = started.elapsed();
        // A fork that succeeded is the child: it must end here, never return into
        // the test runner.
        if let Ok(Fork::Child) = outcome {
            // SAFETY: as in `fork_exiting_child`.
            unsafe { libc::_exit(0) }
        }
        drop(release);
        (outcome, took)
    });

    match outcome {
        Err(err) => match Error::from_io(&err) {
            Some(Error::NotSingleThreaded { threads: 2 }) => {}
            other => {
                return Err(format!(
                    "expected NotSingleThreaded {{ threads: 2 }}, got {other:?} ({err})"
                ));
            }
        },
        Ok(Fork::Parent(pid)) => {
            let _ = reap(pid);
            return Err("a live thread was not refused: the fork ran".to_owned());
        }
        Ok(Fork::Child) => return Err("the child branch returned into the runner".to_owned()),
    }
    if took > REFUSED_WITHIN {
        return Err(format!(
            "the refusal took {took:?}, longer than the {REFUSED_WITHIN:?} bound"
        ));
    }
    Ok(())
}
