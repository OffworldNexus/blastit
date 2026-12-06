//! The boot probe's verdict: did a freshly forked Node view cross the READY
//! barrier (`ADR-0018` point 5)?
//!
//! The bootstrap imports the entry and chooses its export **before** it sends
//! `READY`, so an entry with no usable export exits `1` first. The composition root
//! forks one view before anything listens, calls [`await_ready`], and refuses the
//! boot with what this returns instead of letting the first request answer `502`.
//! The probe waits under the same clock limit the PHP probe does,
//! `BLASTIT_PROBE_TIMEOUT_MS` (`ADR-0010` §3).
//!
//! While it waits, the probe keeps the view's stdout and stderr open and reads both,
//! so a top-level write neither meets a closed pipe nor blocks on a full one. The
//! refusal quotes at most one line: the first `blastit view: ` line the bootstrap
//! wrote, or the first `view <route>: ` line the child sequence wrote, found in the
//! last 2 KiB of stderr and clipped to 400 characters. Nothing else the application
//! printed is copied into a boot refusal: a connection string in an exception text
//! must not become a log line of the supervisor. The prefix is not authenticated, so
//! a line the application writes with the same prefix is quoted as well.

use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::time::{Duration, Instant};

use blastit_sys::{ExitStatus, Pid, Signal, not_loaded_refusal};
use rustix::event::{PollFd, PollFlags, Timespec};
use rustix::io::Errno;

use crate::spawn::ForkedNodeView;

/// The most of the view's stderr the probe keeps: the bootstrap's sentence is the
/// last line it writes.
const STDERR_KEEP: usize = 2048;

/// The most of one quoted line a refusal keeps.
const LINE_MAX: usize = 400;

/// What the bootstrap prefixes every line it writes to stderr with.
const BOOTSTRAP_PREFIX: &str = "blastit view: ";

/// How long a stderr pipe may stay quiet after the view ended before the probe
/// stops reading it: a process the view spawned can hold the write end open.
const TAIL_QUIET: Duration = Duration::from_millis(50);

/// The most time the probe spends reading a view's stderr after the view ended.
const TAIL_BUDGET: Duration = Duration::from_millis(250);

/// Waits up to `within` for the view's `READY`, then ends the view.
///
/// Any bytes on `view.chan` mean the entry loaded and its export was accepted:
/// the first frame a view writes is `READY`. The view is then killed and reaped,
/// because the probe exists to prove the boot, not to serve. A closed channel is
/// the view having exited first, and the status and the bootstrap's own sentence
/// come back as the refusal. A view that is still silent at `within` is stopped and
/// the refusal names the limit.
///
/// # Errors
///
/// The reason the view never reported `READY`: its exit status and the sentence
/// the bootstrap wrote, or that it outlived `within`.
pub fn await_ready(view: ForkedNodeView, route: &str, within: Duration) -> Result<(), String> {
    let ForkedNodeView {
        pid,
        scheduler_end,
        stdout,
        stderr,
        ..
    } = view;
    let mut pipes = Pipes {
        stdout: Some(stdout),
        stderr: Some(stderr),
        tail: Vec::new(),
    };
    match watch(&scheduler_end, &mut pipes, within) {
        Verdict::Ready => {
            end(pid);
            Ok(())
        }
        Verdict::Closed => {
            drain_after_end(&mut pipes);
            let status = reap(pid);
            Err(refusal(route, status, &pipes.tail))
        }
        Verdict::Silent => {
            end(pid);
            Err(not_loaded_refusal("Node app", within))
        }
        Verdict::Failed(reason) => {
            end(pid);
            Err(format!("the view's channel could not be read: {reason}"))
        }
    }
}

enum Verdict {
    Ready,
    Closed,
    Silent,
    Failed(String),
}

/// The view's two output pipes, as the probe holds them while it waits.
struct Pipes {
    /// The view's stdout: read and discarded, so a write at top level never meets
    /// a closed pipe. `None` once it reaches end-of-file.
    stdout: Option<OwnedFd>,
    /// The view's stderr. `None` once it reaches end-of-file.
    stderr: Option<OwnedFd>,
    /// The last [`STDERR_KEEP`] bytes the view wrote to stderr.
    tail: Vec<u8>,
}

/// Polls the channel and both pipes together until one of them says something, or
/// `within` has passed.
fn watch(channel: &OwnedFd, pipes: &mut Pipes, within: Duration) -> Verdict {
    let deadline = Instant::now() + within;
    let mut buf = [0_u8; 4096];
    loop {
        let now = Instant::now();
        if now >= deadline {
            return Verdict::Silent;
        }
        let fds = [
            Some(channel.as_fd()),
            pipes.stdout.as_ref().map(AsFd::as_fd),
            pipes.stderr.as_ref().map(AsFd::as_fd),
        ];
        let [chan, out, err] = match readable(&fds, deadline - now) {
            Ok(ready) => ready,
            Err(err) => return Verdict::Failed(err.to_string()),
        };
        if chan {
            match rustix::io::read(channel, &mut buf) {
                Ok(0) => return Verdict::Closed,
                Ok(_) => return Verdict::Ready,
                Err(Errno::INTR | Errno::AGAIN) => {}
                Err(errno) => return Verdict::Failed(errno.to_string()),
            }
        }
        if out {
            pump(&mut pipes.stdout, &mut buf, None);
        }
        if err {
            pump(&mut pipes.stderr, &mut buf, Some(&mut pipes.tail));
        }
    }
}

/// Waits up to `within` for any of `fds` to be readable or hung up, and says which.
/// A `None` slot is not polled.
fn readable(fds: &[Option<BorrowedFd<'_>>; 3], within: Duration) -> io::Result<[bool; 3]> {
    let mut polls = Vec::with_capacity(fds.len());
    let mut slots = Vec::with_capacity(fds.len());
    for (slot, fd) in fds.iter().enumerate() {
        if let Some(fd) = fd {
            polls.push(PollFd::from_borrowed_fd(*fd, PollFlags::IN));
            slots.push(slot);
        }
    }
    let timespec = Timespec {
        tv_sec: within.as_secs().min(i64::MAX as u64) as _,
        tv_nsec: within.subsec_nanos() as _,
    };
    let mut ready = [false; 3];
    match rustix::event::poll(&mut polls, Some(&timespec)) {
        Ok(_) => {}
        Err(Errno::INTR) => return Ok(ready),
        Err(err) => return Err(err.into()),
    }
    for (poll, slot) in polls.iter().zip(slots) {
        ready[slot] = poll
            .revents()
            .intersects(PollFlags::IN | PollFlags::HUP | PollFlags::ERR);
    }
    Ok(ready)
}

/// Reads what `slot` has once. End-of-file or a read error closes the slot; the
/// bytes go to `keep` when the probe keeps them, trimmed to the last
/// [`STDERR_KEEP`].
fn pump(slot: &mut Option<OwnedFd>, buf: &mut [u8], keep: Option<&mut Vec<u8>>) {
    let Some(fd) = slot.as_ref() else {
        return;
    };
    match rustix::io::read(fd, &mut *buf) {
        Ok(0) => *slot = None,
        Ok(read) => {
            if let Some(keep) = keep {
                keep.extend_from_slice(&buf[..read]);
                let excess = keep.len().saturating_sub(STDERR_KEEP);
                keep.drain(..excess);
            }
        }
        Err(Errno::INTR | Errno::AGAIN) => {}
        Err(_) => *slot = None,
    }
}

/// Reads what a view that has ended left in its stderr. The read stops once the
/// pipe is quiet for [`TAIL_QUIET`], or after [`TAIL_BUDGET`] in all, so a process
/// the view spawned cannot hold the refusal up.
fn drain_after_end(pipes: &mut Pipes) {
    let mut buf = [0_u8; 4096];
    let until = Instant::now() + TAIL_BUDGET;
    while pipes.stderr.is_some() && Instant::now() < until {
        let fds = [None, None, pipes.stderr.as_ref().map(AsFd::as_fd)];
        match readable(&fds, TAIL_QUIET) {
            Ok([_, _, true]) => pump(&mut pipes.stderr, &mut buf, Some(&mut pipes.tail)),
            _ => break,
        }
    }
}

/// `SIGKILL`s the view and reaps it, bounded so a view that cannot die never holds
/// the boot.
fn end(pid: Pid) {
    let _ = blastit_sys::kill(pid, Signal::KILL);
    let _ = reap(pid);
}

/// The status of `pid` once it ends, waiting at most two seconds.
fn reap(pid: Pid) -> Option<ExitStatus> {
    let raw = rustix::process::Pid::from_raw(pid.as_raw())?;
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match rustix::process::waitpid(Some(raw), rustix::process::WaitOptions::NOHANG) {
            Ok(Some((_, status))) => return ExitStatus::from_raw(status.as_raw()),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok(None) | Err(_) => return None,
        }
    }
}

/// The refusal for a view that closed its channel before `READY`: the sentence
/// the bootstrap wrote, or the one the child sequence wrote for `route` before the
/// exec (`view <route>: exec node: …`), else the exit status.
fn refusal(route: &str, status: Option<ExitStatus>, stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let child_prefix = format!("view {route}: ");
    let sentence = text
        .lines()
        .filter_map(|line| {
            line.strip_prefix(BOOTSTRAP_PREFIX)
                .or_else(|| line.strip_prefix(child_prefix.as_str()))
        })
        .map(|line| clip(line.trim()))
        .find(|line| !line.is_empty());
    if let Some(sentence) = sentence {
        return sentence;
    }
    let how = status.map_or_else(
        || "ended".to_owned(),
        |status| format!("stopped ({status})"),
    );
    format!(
        "the view {how} before it reported READY while loading the entry; its own error is \
         not copied here, so run `node <entry file>` from the project to see what it prints"
    )
}

fn clip(line: &str) -> String {
    match line.char_indices().nth(LINE_MAX) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line.to_owned(),
    }
}
