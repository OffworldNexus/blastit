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
//! A save's check (#643) cannot wait: the supervisor's loop owns the process. It
//! holds a [`ProbeWatch`] instead and polls it once per tick. Both forms read the
//! same channel and pipes, quote the same line ([`refusal`]) and end the view the
//! same way, so the verdict is written once.
//!
//! While it waits, the probe keeps the view's stdout and stderr open and reads both,
//! so a top-level write neither meets a closed pipe nor blocks on a full one. The
//! refusal quotes at most one line: the first `blastit view: ` line the bootstrap
//! wrote, or the first `view <route>: ` line the child sequence wrote, found in the
//! last 2 KiB of stderr and clipped to 400 characters. Nothing else the application
//! printed is copied into a boot refusal: a connection string in an exception text
//! must not become a log line of the supervisor. The prefix is not authenticated, so
//! a line the application writes with the same prefix is quoted as well.
//!
//! The one line the bootstrap writes that names the application's own error is a
//! `blastit dev` boot's (`Surface::Dev`): a failed entry import is then `<class>:
//! <first line of its message> (<file>:<line>)`. A production boot writes no such
//! line, so its refusal is the sentence below, with nothing the application wrote.
//!
//! A save's refusal ([`ProbeWatch::start_save`], #643) quotes that bootstrap line when
//! there is one. Only a failure Node reports itself, before the bootstrap could write
//! its line, falls back to more of the same stderr: the first error line (`SyntaxError`,
//! `Error: …`) and the `file:line` header of an entry under the project root, in the
//! bootstrap's own shape, each clipped, never a source line or a stack frame.

use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use blastit_sys::{ExitStatus, Pid, end_probe, not_loaded_refusal};
use rustix::event::{PollFd, PollFlags, Timespec};
use rustix::io::Errno;

use crate::spawn::ForkedNodeView;

/// The most of the view's stderr the probe keeps: the bootstrap's sentence is the
/// last line it writes.
const STDERR_KEEP: usize = 2048;

/// How long a view that closed its channel may still finish exiting on its own, so
/// the refusal quotes its real status rather than the `SIGKILL` that ends the group.
const EXIT_GRACE: Duration = Duration::from_secs(2);

/// The most of one quoted line a boot refusal keeps.
const LINE_MAX: usize = 400;

/// The most of the error line a save's refusal keeps (#643).
const ERROR_MAX: usize = 300;

/// What the bootstrap prefixes every line it writes to stderr with.
const BOOTSTRAP_PREFIX: &str = "blastit view: ";

/// How long a stderr pipe may stay quiet after the view ended before the probe
/// stops reading it: a process the view spawned can hold the write end open.
const TAIL_QUIET: Duration = Duration::from_millis(50);

/// The most time the probe spends reading a view's stderr after the view ended.
const TAIL_BUDGET: Duration = Duration::from_millis(250);

/// The most reads one poll makes of a view's pipes, so a view that writes faster
/// than the supervisor polls cannot hold the loop.
const PUMP_STEPS: usize = 64;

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
    let mut watch = ProbeWatch::start(view, route);
    let pid = watch.pid;
    let deadline = Instant::now() + within;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            end_probe(pid, Duration::ZERO);
            return Err(not_loaded_refusal("Node app", within));
        }
        match watch.look(left) {
            Seen::Busy | Seen::Quiet => {}
            Seen::Ready => {
                end_probe(pid, Duration::ZERO);
                return Ok(());
            }
            Seen::Closed => {
                drain_after_end(&mut watch.pipes);
                let status = end_probe(pid, EXIT_GRACE);
                return Err(refusal(route, status, &watch.pipes.tail));
            }
            Seen::Failed(reason) => {
                end_probe(pid, Duration::ZERO);
                return Err(channel_refusal(&reason));
            }
        }
    }
}

/// A Node view's boot probe, polled instead of waited on (#643). It owns the view's
/// channel and pipes; ending the view is the caller's (`end_probe`, on the pid
/// [`ProbeWatch::pid`] names).
pub struct ProbeWatch {
    pid: Pid,
    channel: OwnedFd,
    pipes: Pipes,
    route: String,
    /// When the view closed its channel. Its exit is then waited for, [`EXIT_GRACE`].
    closed_at: Option<Instant>,
    /// The project root of a save's check (#643). `Some` only for a save: its refusal
    /// names the entry's `file:line` under this root and the error line, which a boot
    /// refusal never does.
    save_root: Option<PathBuf>,
}

/// What one poll of a [`ProbeWatch`] found.
#[derive(Debug, PartialEq, Eq)]
pub enum Check {
    /// Nothing is decided yet.
    Pending,
    /// The view reported `READY`: the entry loaded and its export was accepted.
    Ready,
    /// The view did not load the entry: the refusal sentence [`await_ready`] gives.
    Refused(String),
}

impl ProbeWatch {
    /// Takes over a freshly forked probe view. Nothing is read until the first poll.
    #[must_use]
    pub fn start(view: ForkedNodeView, route: &str) -> Self {
        let ForkedNodeView {
            pid,
            scheduler_end,
            stdout,
            stderr,
            ..
        } = view;
        Self {
            pid,
            channel: scheduler_end,
            pipes: Pipes {
                stdout: Some(stdout),
                stderr: Some(stderr),
                tail: Vec::new(),
            },
            route: route.to_owned(),
            closed_at: None,
            save_root: None,
        }
    }

    /// Takes over the probe view of a save's check (#643). Its refusal names what the
    /// entry's own error said, read from the view's stderr: the bootstrap's line when it
    /// wrote one, the `file:line` header of the entry under `root`, and the first error
    /// line. Source frames and stack frames are never copied.
    #[must_use]
    pub fn start_save(view: ForkedNodeView, route: &str, root: PathBuf) -> Self {
        Self {
            save_root: Some(root),
            ..Self::start(view, route)
        }
    }

    /// The probe view's pid. The caller ends the view with `end_probe` and reaps it.
    #[must_use]
    pub fn pid(&self) -> Pid {
        self.pid
    }

    /// Looks once, without waiting. `exited` is the status the caller has already
    /// reaped for the view, if it has one. A view whose channel closed is refused as
    /// soon as it has exited (its status is quoted), or once `EXIT_GRACE` has passed.
    pub fn poll(&mut self, exited: Option<ExitStatus>) -> Check {
        if self.closed_at.is_none() {
            for _ in 0..PUMP_STEPS {
                match self.look(Duration::ZERO) {
                    Seen::Busy => {}
                    Seen::Quiet => break,
                    Seen::Ready => return Check::Ready,
                    Seen::Closed => {
                        self.closed_at = Some(Instant::now());
                        break;
                    }
                    Seen::Failed(reason) => return Check::Refused(channel_refusal(&reason)),
                }
            }
        }
        let Some(since) = self.closed_at else {
            return Check::Pending;
        };
        self.pump_outputs();
        if exited.is_some() || since.elapsed() >= EXIT_GRACE {
            let sentence = match &self.save_root {
                Some(root) => save_refusal(&self.route, exited, &self.pipes.tail, root),
                None => refusal(&self.route, exited, &self.pipes.tail),
            };
            return Check::Refused(sentence);
        }
        Check::Pending
    }

    /// One poll of the channel and both pipes, waiting up to `wait` for any of them.
    fn look(&mut self, wait: Duration) -> Seen {
        let mut buf = [0_u8; 4096];
        let fds = [
            Some(self.channel.as_fd()),
            self.pipes.stdout.as_ref().map(AsFd::as_fd),
            self.pipes.stderr.as_ref().map(AsFd::as_fd),
        ];
        let [chan, out, err] = match readable(&fds, wait) {
            Ok(ready) => ready,
            Err(err) => return Seen::Failed(err.to_string()),
        };
        if chan {
            match rustix::io::read(&self.channel, &mut buf) {
                Ok(0) => return Seen::Closed,
                Ok(_) => return Seen::Ready,
                Err(Errno::INTR | Errno::AGAIN) => {}
                Err(errno) => return Seen::Failed(errno.to_string()),
            }
        }
        if out {
            pump(&mut self.pipes.stdout, &mut buf, None);
        }
        if err {
            pump(&mut self.pipes.stderr, &mut buf, Some(&mut self.pipes.tail));
        }
        if out || err { Seen::Busy } else { Seen::Quiet }
    }

    /// Reads what the view has written to its pipes, without waiting, once the
    /// channel is closed. At most [`PUMP_STEPS`] reads.
    fn pump_outputs(&mut self) {
        let mut buf = [0_u8; 4096];
        for _ in 0..PUMP_STEPS {
            let fds = [
                None,
                self.pipes.stdout.as_ref().map(AsFd::as_fd),
                self.pipes.stderr.as_ref().map(AsFd::as_fd),
            ];
            let [_, out, err] = match readable(&fds, Duration::ZERO) {
                Ok(ready) => ready,
                Err(_) => return,
            };
            if !out && !err {
                return;
            }
            if out {
                pump(&mut self.pipes.stdout, &mut buf, None);
            }
            if err {
                pump(&mut self.pipes.stderr, &mut buf, Some(&mut self.pipes.tail));
            }
        }
    }
}

/// What one look at a view found, before any verdict.
enum Seen {
    /// Something was read from a pipe, and nothing else is decided.
    Busy,
    /// Nothing was ready.
    Quiet,
    /// The view wrote `READY`.
    Ready,
    /// The view closed its channel.
    Closed,
    /// The channel could not be read.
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

/// Waits up to `wait` for any of `fds` to be readable or hung up, and says which.
/// A `None` slot is not polled.
fn readable(fds: &[Option<BorrowedFd<'_>>; 3], wait: Duration) -> io::Result<[bool; 3]> {
    let mut polls = Vec::with_capacity(fds.len());
    let mut slots = Vec::with_capacity(fds.len());
    for (slot, fd) in fds.iter().enumerate() {
        if let Some(fd) = fd {
            polls.push(PollFd::from_borrowed_fd(*fd, PollFlags::IN));
            slots.push(slot);
        }
    }
    let timespec = Timespec {
        tv_sec: wait.as_secs().min(i64::MAX as u64) as _,
        tv_nsec: wait.subsec_nanos() as _,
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
        .map(|line| clip(line.trim(), LINE_MAX))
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

/// The refusal a save's check gives (#643). The bootstrap's own line is the one source when
/// it wrote one: under `blastit dev` it is `<class>: <message> (<file>:<line>)`, already
/// project-relative and bounded. Without it (Node failed before the bootstrap could catch the
/// error), the line is built the same way from Node's own report: its last error line, with
/// the project root dropped, and the `file:line` header of an entry under `root`. Node's
/// source frame and its stack are never copied. With neither, the boot refusal's wording stands.
fn save_refusal(route: &str, status: Option<ExitStatus>, stderr: &[u8], root: &Path) -> String {
    let text = String::from_utf8_lossy(stderr);
    let child_prefix = format!("view {route}: ");
    let bootstrap = text
        .lines()
        .filter_map(|line| {
            line.strip_prefix(BOOTSTRAP_PREFIX)
                .or_else(|| line.strip_prefix(child_prefix.as_str()))
        })
        .map(|line| clip(line.trim(), LINE_MAX))
        .find(|line| !line.is_empty());
    if let Some(bootstrap) = bootstrap {
        return bootstrap;
    }
    let inside = format!("{}/", root.display());
    // Node prints the error after the source frame, so the last error line is the one it raised.
    let Some(error) = text
        .lines()
        .map(str::trim)
        .rfind(|line| is_error_line(line))
        .map(|line| clip(&line.replace(&inside, ""), ERROR_MAX))
    else {
        return refusal(route, status, stderr);
    };
    match text
        .lines()
        .find_map(|line| entry_header(line.trim(), root))
    {
        Some(header) => format!("{error} ({header})"),
        None => error,
    }
}

/// `line` as Node names a source position, `file:line` or `file:///…:line`, when the file is
/// under `root` and has no `..` in it. The path is returned relative to `root`.
fn entry_header(line: &str, root: &Path) -> Option<String> {
    let line = line.strip_prefix("file://").unwrap_or(line);
    let (path, number) = line.rsplit_once(':')?;
    if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let path = Path::new(path);
    if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
        return None;
    }
    let relative = path.strip_prefix(root).ok()?;
    Some(format!("{}:{number}", relative.display()))
}

/// Whether `line` is an error line in Node's own form: `Kind: message` or `Kind [CODE]:
/// message`, where `Kind` is `SyntaxError`, `TypeError`, … or a plain `Error`. A source line
/// such as `Error('x')` or `Error.captureStackTrace(this)` is not one.
fn is_error_line(line: &str) -> bool {
    const KINDS: [&str; 7] = [
        "SyntaxError",
        "TypeError",
        "ReferenceError",
        "RangeError",
        "EvalError",
        "URIError",
        "Error",
    ];
    KINDS.iter().any(|kind| {
        let Some(rest) = line.strip_prefix(kind) else {
            return false;
        };
        let after_code = match rest.strip_prefix(" [") {
            Some(code_and_rest) => match code_and_rest.split_once(']') {
                Some((code, tail))
                    if !code.is_empty()
                        && code
                            .bytes()
                            .all(|byte| byte.is_ascii_uppercase() || byte == b'_') =>
                {
                    tail
                }
                _ => return false,
            },
            None => rest,
        };
        after_code.starts_with(':')
    })
}

/// The refusal for a channel that could not be read at all.
fn channel_refusal(reason: &str) -> String {
    format!("the view's channel could not be read: {reason}")
}

fn clip(line: &str, max: usize) -> String {
    match line.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: &str = "/home/app";

    /// The save refusal `stderr` gives, for a view on `site` under [`ROOT`].
    fn save(stderr: &str) -> String {
        save_refusal("site", None, stderr.as_bytes(), Path::new(ROOT))
    }

    #[test]
    fn a_save_refusal_names_the_entry_and_its_error_and_never_the_source() {
        let stderr = "file:///home/app/server.mjs:3\n  throw new Error('boom');\n  ^\n\n\
                      Error: boom\n    at file:///home/app/server.mjs:3:9\n\nNode.js v22.0.0\n";
        assert_eq!(save(stderr), "Error: boom (server.mjs:3)");
    }

    #[test]
    fn a_source_line_that_reads_like_an_error_call_is_never_copied() {
        let stderr = "/home/app/server.mjs:4\n    Error.captureStackTrace(this);\n    ^\n\n\
                      Error('x') was not thrown\nError: boom\n";
        let sentence = save(stderr);
        assert_eq!(sentence, "Error: boom (server.mjs:4)");
        assert!(!sentence.contains("captureStackTrace") && !sentence.contains("was not thrown"));
    }

    #[test]
    fn a_header_outside_the_project_root_or_through_dotdot_is_not_copied() {
        let outside = save("/etc/passwd:5\nError: boom\n");
        assert_eq!(outside, "Error: boom");
        let traversal = save("/home/app/../etc/server.mjs:2\nError: boom\n");
        assert_eq!(traversal, "Error: boom");
        let sibling = save("/home/application/server.mjs:2\nError: boom\n");
        assert_eq!(sibling, "Error: boom");
    }

    #[test]
    fn a_node_module_error_keeps_its_code_and_message_without_the_project_root() {
        let stderr = "Error [ERR_MODULE_NOT_FOUND]: Cannot find module '/home/app/no.mjs' \
                      imported from /home/app/server.mjs\n";
        assert_eq!(
            save(stderr),
            "Error [ERR_MODULE_NOT_FOUND]: Cannot find module 'no.mjs' imported from server.mjs"
        );
    }

    #[test]
    fn a_bootstrap_line_that_quotes_the_error_is_the_one_copy() {
        let sentence = save("blastit view: Error: boom\nError: boom\n");
        assert_eq!(sentence, "Error: boom");
    }

    #[test]
    fn the_dev_bootstrap_line_is_the_save_refusal_and_nothing_node_printed_is_added() {
        let stderr = "file:///home/app/server.mjs:2\n  throw new Error('boom');\n\n\
                      blastit view: the entry did not load: Error: boom (server.mjs:2)\n\
                      Error: boom\n    at file:///home/app/server.mjs:2:7\n";
        assert_eq!(
            save(stderr),
            "the entry did not load: Error: boom (server.mjs:2)"
        );
    }

    #[test]
    fn an_error_line_is_clipped_to_its_bound() {
        let long = format!("Error: {}\n", "x".repeat(ERROR_MAX * 2));
        let sentence = save(&long);
        assert_eq!(sentence.chars().count(), ERROR_MAX + 1);
        assert!(sentence.ends_with('…'));
    }

    #[test]
    fn with_nothing_to_quote_the_boot_wording_stands() {
        let sentence = save("warning: something else\n");
        assert!(sentence.contains("its own error is not copied here"));
    }
}
