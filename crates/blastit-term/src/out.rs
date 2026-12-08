//! The writers (`cli-ux.md` §4.3, R17, R20, §6.3): the only route from a block to fd 1
//! or fd 2. Each write goes straight to the descriptor, with no lock and no thread, so a
//! `fork` never inherits a locked mutex. The stdout write needs a [`Human`] token, and
//! the JSON document needs a [`JsonSlot`], so the two products cannot mix.

use std::cell::{Cell, RefCell};

use crate::caps::Caps;

/// Where a stream's bytes go. `Buffer` keeps them, for tests and for capture.
#[derive(Debug)]
pub enum Sink {
    /// File descriptor 1.
    Stdout,
    /// File descriptor 2.
    Stderr,
    /// An in-memory buffer.
    Buffer(RefCell<Vec<u8>>),
}

/// What the one document of a run is: human text, or one JSON value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Product {
    /// Human text on stdout.
    Human,
    /// One JSON document on stdout.
    Json,
}

/// The right to write human text to stdout. It is zero-sized, and its field is
/// private, so only [`Out::human`] can make one, and only in [`Product::Human`] mode
/// (R20).
#[derive(Debug, Clone, Copy)]
pub struct Human(());

/// The right to write the one JSON document. [`Out::json`] hands it out once, and
/// [`JsonSlot::write`] consumes it.
#[derive(Debug)]
pub struct JsonSlot<'a> {
    out: &'a Out,
}

/// The two streams of one process, each with its capabilities.
#[derive(Debug)]
pub struct Out {
    stdout: Sink,
    stderr: Sink,
    stdout_caps: Caps,
    stderr_caps: Caps,
    product: Product,
    json_taken: Cell<bool>,
}

impl Out {
    /// The streams for one run. `product` decides which token exists.
    pub fn new(
        stdout: Sink,
        stderr: Sink,
        stdout_caps: Caps,
        stderr_caps: Caps,
        product: Product,
    ) -> Self {
        Self {
            stdout,
            stderr,
            stdout_caps,
            stderr_caps,
            product,
            json_taken: Cell::new(false),
        }
    }

    /// The capabilities of stdout.
    pub fn stdout_caps(&self) -> Caps {
        self.stdout_caps
    }

    /// The capabilities of stderr.
    pub fn stderr_caps(&self) -> Caps {
        self.stderr_caps
    }

    /// The token for human text on stdout. `None` in JSON mode.
    pub fn human(&self) -> Option<Human> {
        (self.product == Product::Human).then_some(Human(()))
    }

    /// The token for the one JSON document. `None` in human mode, and `None` after the
    /// first call.
    pub fn json(&self) -> Option<JsonSlot<'_>> {
        let first = self.product == Product::Json && !self.json_taken.replace(true);
        first.then_some(JsonSlot { out: self })
    }

    /// Writes `text` to stdout.
    pub fn stdout(&self, _human: &Human, text: &str) {
        emit(&self.stdout, text.as_bytes());
    }

    /// Writes `text` to stderr.
    pub fn stderr(&self, text: &str) {
        emit(&self.stderr, text.as_bytes());
    }

    /// The bytes a buffered stdout has received. `None` when stdout is a descriptor.
    pub fn captured_stdout(&self) -> Option<Vec<u8>> {
        captured(&self.stdout)
    }

    /// The bytes a buffered stderr has received. `None` when stderr is a descriptor.
    pub fn captured_stderr(&self) -> Option<Vec<u8>> {
        captured(&self.stderr)
    }
}

impl JsonSlot<'_> {
    /// Writes the document to stdout. The slot is consumed, so there is one write.
    pub fn write(self, document: &str) {
        emit(&self.out.stdout, document.as_bytes());
    }
}

fn captured(sink: &Sink) -> Option<Vec<u8>> {
    match sink {
        Sink::Buffer(bytes) => Some(bytes.borrow().clone()),
        Sink::Stdout | Sink::Stderr => None,
    }
}

#[cfg(unix)]
fn emit(sink: &Sink, bytes: &[u8]) {
    match sink {
        Sink::Buffer(buffer) => buffer.borrow_mut().extend_from_slice(bytes),
        Sink::Stdout => write_fd(1, bytes),
        Sink::Stderr => write_fd(2, bytes),
    }
}

/// Writes every byte of `bytes` to `fd`, retrying `EINTR` and partial writes. A
/// failure is dropped: a dead pipe must never stop the process, as in `logs/lines.rs`.
#[cfg(unix)]
fn write_fd(fd: i32, bytes: &[u8]) {
    #[expect(
        unsafe_code,
        reason = "fd 1 and fd 2 are the process's standard streams, owned by no Rust value; the borrow lasts for this call and only writes"
    )]
    let fd = unsafe { std::os::fd::BorrowedFd::borrow_raw(fd) };
    let mut written = 0;
    while written < bytes.len() {
        match rustix::io::write(fd, &bytes[written..]) {
            Ok(0) => return,
            Ok(count) => written += count,
            Err(rustix::io::Errno::INTR) => {}
            Err(_) => return,
        }
    }
}

#[cfg(not(unix))]
fn emit(sink: &Sink, bytes: &[u8]) {
    use std::io::Write;
    match sink {
        Sink::Buffer(buffer) => buffer.borrow_mut().extend_from_slice(bytes),
        Sink::Stdout => {
            let _ = std::io::stdout().write_all(bytes);
        }
        Sink::Stderr => {
            let _ = std::io::stderr().write_all(bytes);
        }
    }
}
