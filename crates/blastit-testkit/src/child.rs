//! Bounded waits on a child process, and the output the child wrote (ADR-0019
//! point 2).
//!
//! Nothing here waits without a deadline, except the reap after a `SIGKILL` (see
//! `kill_and_reap`). [`wait_or_kill`] and [`terminate`] reap their child on every
//! path. [`wait_exit`] only waits: it kills nothing. [`collect`] and [`output`] are the
//! bounded replacements for `Child::wait_with_output`, and they read the pipes while
//! they wait, so a child that fills a pipe cannot stall. [`await_pipe_line`] waits for
//! a line on a pipe without a thread. [`Lines`] is the only item of this crate that
//! starts a thread: it reads one pipe to its end on a thread of its own.

use std::io::{self, Read};
use std::os::fd::AsFd;
use std::process::{Child, ExitStatus, Output};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use rustix::process::{Pid, Signal, kill_process, kill_process_group};

use crate::wait;

/// How often a bounded wait looks at the child, or at the captured output, again.
const STEP: Duration = Duration::from_millis(10);

/// Waits up to `within` for `child` to exit and returns its status.
///
/// On the deadline it kills the child, reaps it, and returns `None`, so a `None`
/// means the child had to be killed.
pub fn wait_or_kill(child: &mut Child, within: Duration) -> Option<ExitStatus> {
    let status = wait_exit(child, within);
    if status.is_none() {
        kill_and_reap(child);
    }
    status
}

/// [`wait_or_kill`] for a child spawned with `process_group(0)`: at the deadline the whole
/// process group it leads is killed, so the grandchildren it started (an npm lifecycle
/// script, say) die with it. Returns `None` only when the group had to be killed.
pub fn wait_group_or_kill(child: &mut Child, within: Duration) -> Option<ExitStatus> {
    let status = wait_exit(child, within);
    if status.is_none() {
        // The child is not reaped yet, so its pid still names the group it leads.
        let _ = kill_process_group(Pid::from_child(child), Signal::KILL);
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
    wait_exit(child, grace).or_else(|| kill_and_reap(child))
}

/// Waits up to `within` for `child` to exit and returns its status.
///
/// `None` means it had not exited by then, or polling failed. This kills nothing and
/// reaps nothing on the deadline: the caller decides what a child still running at
/// the deadline needs.
pub fn wait_exit(child: &mut Child, within: Duration) -> Option<ExitStatus> {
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
#[expect(
    clippy::disallowed_methods,
    reason = "the reap after SIGKILL: a child killed that way exits at once and this wait collects its status. The exception is a process in uninterruptible sleep (state D): the kernel acts on SIGKILL only when that sleep ends, so this wait can block on it. A deadline here would only leave a zombie that nothing else reaps, so the wait stays unbounded and that D-state case is accepted"
)]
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

    /// Everything read so far, as bytes.
    pub fn bytes(&self) -> Vec<u8> {
        self.bytes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Everything read so far, decoded as UTF-8 (a bad byte becomes U+FFFD).
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.bytes()).into_owned()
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

/// Waits up to `within` for `pipe` to show `needle` or to reach its end, and returns
/// everything read from it so far.
///
/// This is the thread-free wait for a pipe. It polls the descriptor and reads only
/// what is ready, so it starts no thread: a suite that `fork(2)`s can use it where
/// [`Lines`] cannot, since `blastit_sys::fork` refuses a process with a second
/// thread. Unlike [`Lines::await_line`] it does not panic at the deadline; it returns
/// the text seen so far, and the caller decides what a missing line means.
pub fn await_pipe_line(pipe: &mut (impl Read + AsFd), needle: &str, within: Duration) -> String {
    let deadline = Instant::now() + within;
    let mut text = Vec::new();
    let mut buf = [0_u8; 4096];
    let mut closed = false;
    // `wait::until` gets one step more than `within`, so its own panic cannot fire
    // before the probe returns at `deadline`.
    wait::until(within + STEP, "a line on a pipe", || {
        let now = Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        let mut pollfd = [PollFd::from_borrowed_fd(pipe.as_fd(), PollFlags::IN)];
        match poll(&mut pollfd, Some(&now)) {
            Ok(0) => {}
            Ok(_) => match pipe.read(&mut buf) {
                Ok(0) => closed = true,
                Ok(read) => text.extend_from_slice(&buf[..read]),
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => closed = true,
            },
            Err(Errno::INTR) => {}
            Err(_) => closed = true,
        }
        let seen = String::from_utf8_lossy(&text).into_owned();
        if closed || seen.contains(needle) || Instant::now() >= deadline {
            Ok(seen)
        } else {
            Err(seen)
        }
    })
}

/// What [`collect`] gathered from a child that has finished.
#[derive(Debug)]
pub struct Collected {
    /// The exit status, or `None` when the child had to be killed.
    pub status: Option<ExitStatus>,
    /// The child's stdout, read to its end. Empty when it was not piped.
    pub stdout: Vec<u8>,
    /// The child's stderr, read to its end. Empty when it was not piped.
    pub stderr: Vec<u8>,
}

/// Waits up to `within` for `child` and returns its status with what it wrote to
/// each piped stream: the bounded replacement for `Child::wait_with_output`.
///
/// The child's `stdout` and `stderr` must be piped before the call, and are taken
/// here. A child killed at the deadline is reaped. Each pipe then drains on its own
/// bound of `within`, so output still in the pipe at exit is kept. The call therefore
/// takes at most about three `within`: up to `within` for the wait, then up to
/// `within` for stdout and up to `within` more for stderr. A grandchild that holds a
/// pipe open cannot stall the call past those bounds.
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

/// [`collect`] as a [`std::process::Output`], with the same bounds.
///
/// A child that has not exited by the deadline is killed and reaped, and this
/// panics, naming what it wrote, so a caller never waits without a bound.
pub fn output(child: &mut Child, within: Duration) -> Output {
    let collected = collect(child, within);
    match collected.status {
        Some(status) => Output {
            status,
            stdout: collected.stdout,
            stderr: collected.stderr,
        },
        None => panic!(
            "the child did not exit within {within:?}\n--- stdout\n{}\n--- stderr\n{}",
            String::from_utf8_lossy(&collected.stdout),
            String::from_utf8_lossy(&collected.stderr)
        ),
    }
}

/// The bytes of one captured pipe, after it has drained for up to `within`.
fn drain(lines: Option<Lines>, within: Duration) -> Vec<u8> {
    lines.map_or_else(Vec::new, |lines| {
        lines.finish(within);
        lines.bytes()
    })
}
