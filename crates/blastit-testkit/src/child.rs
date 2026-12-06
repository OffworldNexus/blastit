//! Bounded waits on a child process, and the output the child wrote (ADR-0019
//! point 2).
//!
//! Nothing here waits without a deadline. [`wait_or_kill`] and [`terminate`]
//! reap their child on every path, and [`collect`] is the bounded replacement for
//! `Child::wait_with_output`. [`Lines`] is the only item of this crate that starts
//! a thread: it reads one pipe to its end on a thread of its own.

use std::io::{self, Read};
use std::process::{Child, ExitStatus};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process};

/// How often a bounded wait looks at the child, or at the captured output, again.
const STEP: Duration = Duration::from_millis(10);

/// Waits up to `within` for `child` to exit and returns its status.
///
/// On the deadline it kills the child, reaps it, and returns `None`, so a `None`
/// means the child had to be killed.
pub fn wait_or_kill(child: &mut Child, within: Duration) -> Option<ExitStatus> {
    let status = poll_exit(child, within);
    if status.is_none() {
        kill_and_reap(child);
    }
    status
}

/// Asks `child` to stop with `SIGTERM` and waits up to `grace` for the exit. If it
/// is still running then, it is killed with `SIGKILL` and reaped.
///
/// Returns the child's status, or `None` only when that final `wait` fails. A
/// child that has already exited is reaped here and never signalled, so a pid
/// that the kernel may have reused is never hit.
pub fn terminate(child: &mut Child, grace: Duration) -> Option<ExitStatus> {
    if let Ok(Some(status)) = child.try_wait() {
        return Some(status);
    }
    let _ = kill_process(Pid::from_child(child), Signal::TERM);
    poll_exit(child, grace).or_else(|| kill_and_reap(child))
}

/// Polls `child` for its exit until `within` has passed.
///
/// `None` means it had not exited by then, or polling failed. The caller decides
/// what to kill.
fn poll_exit(child: &mut Child, within: Duration) -> Option<ExitStatus> {
    let deadline = Instant::now() + within;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if Instant::now() < deadline => thread::sleep(STEP),
            Ok(None) | Err(_) => return None,
        }
    }
}

/// Kills `child` and reaps it. The status is `None` only when the final `wait` fails.
fn kill_and_reap(child: &mut Child) -> Option<ExitStatus> {
    let _ = child.kill();
    child.wait().ok()
}

/// The output of one pipe, read to its end on a thread of its own.
///
/// This is the only item of the testkit that starts a thread: one per capture.
/// The thread exits at end of file or on a read error. It is not joined, so a
/// grandchild that keeps the pipe open cannot hang the test that reads it.
pub struct Lines {
    bytes: Arc<Mutex<Vec<u8>>>,
    done: Receiver<()>,
}

impl Lines {
    /// Starts a thread that reads `source` into a buffer until end of file.
    ///
    /// Use it on a child's `stdout` or `stderr`, taken before the wait.
    pub fn capture<R: Read + Send + 'static>(mut source: R) -> Self {
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&bytes);
        let (done, finished) = mpsc::channel();
        thread::spawn(move || {
            let mut chunk = [0_u8; 8192];
            loop {
                match source.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(count) => {
                        let mut buffer = sink.lock().unwrap_or_else(PoisonError::into_inner);
                        buffer.extend_from_slice(&chunk[..count]);
                    }
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
            let _ = done.send(());
        });
        Self {
            bytes,
            done: finished,
        }
    }

    /// Everything read so far, decoded as UTF-8 (a bad byte becomes U+FFFD).
    pub fn text(&self) -> String {
        let bytes = self.bytes.lock().unwrap_or_else(PoisonError::into_inner);
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// Waits up to `within` for the pipe to reach its end, so that [`Lines::text`]
    /// holds all of it. Returns at once once it has.
    pub fn finish(&self, within: Duration) {
        let _ = self.done.recv_timeout(within);
    }

    /// Waits up to `within` for a line containing `needle` and returns that line.
    ///
    /// Panics when none arrives in time, with the text seen so far.
    pub fn await_line(&self, needle: &str, within: Duration) -> String {
        let deadline = Instant::now() + within;
        loop {
            let text = self.text();
            if let Some(line) = text.lines().find(|line| line.contains(needle)) {
                return line.to_owned();
            }
            if Instant::now() >= deadline {
                panic!(
                    "no line containing {needle:?} within {within:?}; the output so far:\n{text}"
                );
            }
            thread::sleep(STEP);
        }
    }
}

/// What [`collect`] gathered from a child that has finished.
#[derive(Debug)]
pub struct Collected {
    /// The exit status, or `None` when the child had to be killed.
    pub status: Option<ExitStatus>,
    /// The child's stdout, read to its end. Empty when it was not piped.
    pub stdout: String,
    /// The child's stderr, read to its end. Empty when it was not piped.
    pub stderr: String,
}

/// Waits up to `within` for `child` and returns its status with what it wrote to
/// each piped stream: the bounded replacement for `Child::wait_with_output`.
///
/// The child's `stdout` and `stderr` must be piped before the call, and are taken
/// here. A child killed at the deadline is reaped. Each pipe then drains for up to
/// `within` more, so output still in the pipe at exit is kept, and a grandchild
/// that holds a pipe open cannot stall the call past that bound.
pub fn collect(child: &mut Child, within: Duration) -> Collected {
    let stdout = child.stdout.take().map(Lines::capture);
    let stderr = child.stderr.take().map(Lines::capture);
    let status = wait_or_kill(child, within);
    Collected {
        status,
        stdout: drain(stdout, within),
        stderr: drain(stderr, within),
    }
}

/// The text of one captured pipe, after it has drained for up to `within`.
fn drain(lines: Option<Lines>, within: Duration) -> String {
    lines.map_or_else(String::new, |lines| {
        lines.finish(within);
        lines.text()
    })
}
