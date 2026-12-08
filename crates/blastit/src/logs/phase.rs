//! The waiting line (`cli-ux.md` §5.6): one line on stderr before a wait a person is
//! watching. On a terminal that can rewrite a line, the probe's answer replaces it, but
//! only if nothing was written after it. A pipe, a JSON stream and `-q` get the first line
//! or nothing at all.

use std::time::Instant;

use blastit_events::Level;
use blastit_term::blocks::Phase;
use blastit_term::out::rewrite_last_line;
use blastit_term::units::Elapsed;

use super::emit::Emitter;
use super::lines::write_bytes;

/// A wait that has begun. It remembers whether its starting line was shown, and how many
/// writes the emitter had made once that line was out.
#[derive(Debug)]
pub struct Waiting {
    subject: String,
    began: Instant,
    shown: bool,
    mark: u64,
}

impl Waiting {
    /// Writes `starting <subject>` to stderr, when the human format and the level show
    /// it, and starts the clock. The count is taken after the line, so the line itself is
    /// not a write that stops it being rewritten.
    pub fn begin(emitter: &Emitter, subject: &str) -> Self {
        let shown = emitter.is_pretty() && emitter.shows(Level::Info);
        if shown {
            let line = Phase::starting(subject).render(emitter.stderr_caps());
            let _ = write_bytes(libc::STDERR_FILENO, line.as_bytes());
        }
        Self {
            subject: subject.to_string(),
            began: Instant::now(),
            shown,
            mark: emitter.writes().mark(),
        }
    }

    /// Ends the wait. `started <subject> in <elapsed>` replaces the starting line when the
    /// terminal can rewrite it and nothing has been written since. Otherwise nothing more
    /// is printed.
    pub fn finish(self, emitter: &Emitter) {
        if !self.shown {
            return;
        }
        let caps = emitter.stderr_caps();
        let line = Phase::started(&self.subject, Elapsed(self.began.elapsed())).render(caps);
        if let Some(bytes) = rewrite_last_line(caps, emitter.writes(), self.mark, &line) {
            let _ = write_bytes(libc::STDERR_FILENO, bytes.as_bytes());
        }
    }
}
