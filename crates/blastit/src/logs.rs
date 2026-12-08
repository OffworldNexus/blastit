//! The log collector: pipes in, one event stream out (§8.1).
//!
//! init is the **only** process that writes to stdout, so lines never
//! interleave. Everything else arrives over pipes:
//!
//! * http, scheduler and dbproxy send structured events to a dedicated events
//!   pipe — one JSON object per line, written with a single `write` so a line
//!   is never split by a peer (≤ 2048 bytes is well under `PIPE_BUF`).
//! * every child's stdout and stderr go to their own pipe, and init wraps each
//!   complete line in an `app.output` event.
//!
//! [`Emitter`] stamps `component` — and `route`, where the pipe implies one —
//! from *which pipe* the data came from, so a compromised view cannot forge
//! another component's events: the most it can do is print lines labelled as
//! its own app output.

mod emit;
mod lines;
mod phase;
mod pretty;
mod refuse;

pub use emit::{Colour, Emitter, Pipe};
pub use lines::{LineBuffer, lossy, output_event, write_bytes, write_line};
pub use phase::Waiting;
#[cfg(feature = "python")]
pub use refuse::fail_sentence;
pub use refuse::{fail, refuse_text, text_refusals};

/// Largest partial line init will hold before flushing it as it is (§8.1).
///
/// DigitalOcean truncates forwarded lines at 2048 bytes, and a line with no
/// newline at all must not grow without bound: past this, the bytes are logged
/// as a line of their own.
pub const MAX_LINE_BYTES: usize = 64 * 1024;
