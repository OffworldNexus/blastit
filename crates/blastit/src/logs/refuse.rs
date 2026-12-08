//! Fatal refusals and startup phase lines (§1.1, §1.2): how init stops, and how
//! it tells a person what it is waiting for.

use blastit_events::{Component, Level, Stream};

use super::emit::{Colour, Emitter};
use super::lines::{output_event, write_line};

/// Prints `message` as error-level `app.output` events, one per line, and exits
/// non-zero (§4: a half-started sandbox is worse than a crash loop).
///
/// On a stream a person is watching — a TTY, [`LogFormat::Pretty`](crate::config::LogFormat::Pretty) — the same
/// sentence is written to stderr as prose instead, and stdout stays empty: a
/// machine reading the event stream is not there, and JSON on the terminal was
/// the one refusal nobody could read (`§1.1`, A10.3). The decision was taken
/// once, by the composition root, when the [`Emitter`] was built.
///
/// This uses `_exit`, not `std::process::exit`: init may be running with CPython
/// initialised and the GIL held, and running libc's `atexit` handlers there can
/// deadlock.
pub fn fail(emitter: &Emitter, message: &str) -> ! {
    if emitter.refuses_in_text() {
        refuse_text(message);
    }
    if message.is_empty() {
        emitter.emit(
            &output_event(Component::Init, None, Stream::Stderr, "fatal").with_level(Level::Error),
        );
    }
    for line in message.lines() {
        emitter.emit(
            &output_event(Component::Init, None, Stream::Stderr, line).with_level(Level::Error),
        );
    }
    crate::coverage::flush();
    // SAFETY: `_exit` never returns and runs no handler.
    unsafe { libc::_exit(1) }
}

/// A fatal refusal whose sentence already carries its `blastit {cmd}: ` head.
///
/// The error type is the one owner of that head (the discovery's `Display`),
/// so this printer emits the sentence **verbatim**: prose on stderr without a
/// second `blastit: `, and the same one JSON event per line. A boot that mixed
/// both heads printed `blastit: blastit serve: …` on one lane and
/// `blastit serve: …` on the other.
#[cfg(feature = "python")]
pub fn fail_sentence(emitter: &Emitter, message: &str) -> ! {
    if emitter.refuses_in_text() {
        for line in message.lines() {
            eprintln!("{line}");
        }
        crate::coverage::flush();
        // SAFETY: `_exit` never returns and runs no handler.
        unsafe { libc::_exit(1) }
    }
    fail(emitter, message)
}

/// A fatal refusal as prose on stderr, for a boot a person is watching
/// (`§1.1`): the first line carries blastit's name, and every continuation line
/// is printed as it was written (the advice's own indentation).
pub fn refuse_text(message: &str) -> ! {
    for (index, line) in message.lines().enumerate() {
        if index == 0 {
            eprintln!("blastit: {line}");
        } else {
            eprintln!("{line}");
        }
    }
    crate::coverage::flush();
    // SAFETY: the boot is aborting; `_exit` runs no handler.
    unsafe { libc::_exit(1) }
}

/// Whether a boot that has not read its settings yet should refuse in prose.
///
/// The root read `BLASTIT_LOG_FORMAT` before `Config::from_env` can fail, and
/// carries the answer in `colour`: a pipeline that asked for `json` still gets the
/// event stream, and a person at a terminal gets a sentence on stderr. Nothing here
/// reads the environment or a terminal.
pub fn text_refusals(colour: Colour) -> bool {
    colour.stderr && !colour.json_log
}

/// One startup phase line, on stderr, before a wait that can take a while
/// (`§1.2`).
///
/// A person watching a boot must always see a line before the server blocks, or
/// a slow start looks hung. The line goes to stderr — the progress stream, not
/// the event stream — and only in the human format, so a `json` boot writes
/// exactly the events it did before. It is an `info` row in every other respect,
/// so the level hides it too: `-q` prints no phase line.
pub fn phase(emitter: &Emitter, label: &str, detail: &str) {
    if emitter.is_pretty() && emitter.shows(Level::Info) {
        write_line(libc::STDERR_FILENO, &phase_line(label, detail));
    }
}

/// The text of one [`phase`] line: `  <label>  <detail>`, the two columns
/// wide enough for the labels this build uses (`dbproxy`, `app`).
pub fn phase_line(label: &str, detail: &str) -> String {
    format!("  {label:<10} {detail}")
}
