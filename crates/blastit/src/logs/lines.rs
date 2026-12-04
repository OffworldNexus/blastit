//! Line plumbing (§8.1): the raw writes init and every child use, the bounded
//! assembler a pipe is read through, and the `app.output` event builder.

use std::os::fd::{BorrowedFd, RawFd};

use blastit_events::{AppOutput, Component, Event, EventKind, Stream};

use super::MAX_LINE_BYTES;

/// Writes one line, with its newline, to `fd` in a single `write`.
///
/// This is how every child sends an event to init: one `write` per line means
/// lines never interleave, and a line of at most [`blastit_events::MAX_EVENT_BYTES`]
/// is well under `PIPE_BUF`, so it arrives whole.
///
/// A failure is swallowed: the pipe is gone, or the process is being torn down,
/// and losing a log line must never stop the server. `EINTR` is retried.
pub fn write_line(fd: RawFd, line: &str) {
    let mut bytes = Vec::with_capacity(line.len() + 1);
    bytes.extend_from_slice(line.as_bytes());
    bytes.push(b'\n');
    let _ = write_bytes(fd, &bytes);
}

/// Writes `bytes` to `fd` as-is, retrying `EINTR`.
///
/// [`write_line`] is this with the newline appended to a fresh buffer; the
/// event sink owns one buffer per thread and appends its own newline, so a
/// request costs no copy on the way to the pipe. The failure handling is
/// [`write_line`]'s: a dead pipe must never stop the server.
///
/// Returns whether every byte went to the pipe, so a caller with nothing left
/// to write to can stop trying.
pub fn write_bytes(fd: RawFd, bytes: &[u8]) -> bool {
    // SAFETY: the caller passes the descriptor it wants written to; nothing
    // here takes ownership of it, and it stays open for the caller's lifetime.
    let borrowed = unsafe { BorrowedFd::borrow_raw(fd) };
    let mut written = 0;
    while written < bytes.len() {
        match rustix::io::write(borrowed, &bytes[written..]) {
            Ok(0) => return false,
            Ok(count) => written += count,
            Err(rustix::io::Errno::INTR) => {}
            Err(_) => return false,
        }
    }
    true
}

/// A bounded line assembler for one pipe (§8.1's line size rules).
///
/// Bytes are appended until a newline ends a line; a line that grows past
/// [`MAX_LINE_BYTES`] without one is flushed as it is, so a child cannot make
/// init allocate without bound.
#[derive(Debug)]
pub struct LineBuffer {
    bytes: Vec<u8>,
}

impl LineBuffer {
    /// An empty buffer.
    pub fn new() -> Self {
        Self {
            bytes: Vec::with_capacity(1024),
        }
    }

    /// Appends `chunk`, pushing every complete line into `lines`.
    ///
    /// `lines` is not cleared here: the caller decides when to empty it.
    pub fn push(&mut self, chunk: &[u8], lines: &mut Vec<Vec<u8>>) {
        self.bytes.extend_from_slice(chunk);
        loop {
            if let Some(end) = self.bytes.iter().position(|byte| *byte == b'\n') {
                let mut line: Vec<u8> = self.bytes.drain(..=end).collect();
                line.pop();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                lines.push(line);
                continue;
            }
            if self.bytes.len() >= MAX_LINE_BYTES {
                lines.push(std::mem::take(&mut self.bytes));
                continue;
            }
            return;
        }
    }

    /// Pushes whatever is left, as a final line, when the pipe reached EOF.
    pub fn flush(&mut self, lines: &mut Vec<Vec<u8>>) {
        if self.bytes.is_empty() {
            return;
        }
        let mut line = std::mem::take(&mut self.bytes);
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        lines.push(line);
    }
}

impl Default for LineBuffer {
    fn default() -> Self {
        Self::new()
    }
}

/// One line of app output as a string, lossily decoded: §8.1 logs text, and a
/// child's output is not guaranteed to be UTF-8.
pub fn lossy(line: &[u8]) -> String {
    String::from_utf8_lossy(line).into_owned()
}

/// Builds an `app.output` event for one line, for tests and for init's own
/// failures.
pub fn output_event(
    component: Component,
    route: Option<&str>,
    stream: Stream,
    line: &str,
) -> Event {
    let event = Event::now(
        component,
        EventKind::AppOutput(AppOutput::new(stream, line.to_string())),
    );
    match route {
        Some(route) => event.with_route(route.to_string()),
        None => event,
    }
}
