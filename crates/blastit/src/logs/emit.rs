//! Emission (§8.1): the single writer of blastit's event stream, the pipe a
//! forwarded line came from, and the terminal [`Colour`] decision it is built
//! with.

use std::cell::RefCell;
use std::os::fd::RawFd;

use blastit_events::{
    Component, Event, EventKind, Level, MAX_EVENT_BYTES, ManifestWarning, Stream, encode_json,
    encode_pretty, restamp_json_into, split_app_output,
};
use blastit_term::caps::Caps;
use blastit_term::out::Writes;
use serde_json::{Map, Value};

use super::lines::{write_bytes, write_line};
use super::pretty::pretty_line;
use crate::config::LogFormat;

// One reusable line buffer per thread, for `Emitter::forward`.
//
// init's own thread is the only caller in production, and a forwarded line is
// never longer than `MAX_EVENT_BYTES`; a buffer per thread keeps the canonical
// line off the heap for every event a child forwards, and stays correct if a
// test drives an emitter from its own thread.
thread_local! {
    static FORWARDED_LINE: RefCell<Vec<u8>> = RefCell::new(Vec::with_capacity(MAX_EVENT_BYTES + 1));
}

/// Which pipe a line came from, which is what the event is stamped with (§8.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pipe {
    /// An events pipe: already a structured event, stamped with `component`.
    Events {
        /// The process the pipe belongs to.
        component: Component,
    },
    /// A stdout pipe: a line of app output.
    Stdout {
        /// The process the pipe belongs to.
        component: Component,
        /// The route, when the pipe belongs to a view process.
        route: Option<String>,
    },
    /// A stderr pipe: a line of app output, logged at `warn`.
    Stderr {
        /// The process the pipe belongs to.
        component: Component,
        /// The route, when the pipe belongs to a view process.
        route: Option<String>,
    },
}

impl Pipe {
    /// The component this pipe's data belongs to.
    pub fn component(&self) -> Component {
        match self {
            Self::Events { component }
            | Self::Stdout { component, .. }
            | Self::Stderr { component, .. } => *component,
        }
    }

    /// The route this pipe's data belongs to, if the pipe implies one.
    pub fn route(&self) -> Option<&str> {
        match self {
            Self::Stdout { route, .. } | Self::Stderr { route, .. } => route.as_deref(),
            Self::Events { .. } => None,
        }
    }

    /// Whether this pipe carries structured events rather than app output.
    pub fn is_events(&self) -> bool {
        matches!(self, Self::Events { .. })
    }
}

/// The single writer of blastit's event stream (§8.1).
///
/// It owns a descriptor (stdout in production), the format and the minimum
/// level, and it never blocks on anything but that descriptor.
#[derive(Debug)]
pub struct Emitter {
    fd: RawFd,
    format: LogFormat,
    level: Level,
    color: bool,
    /// Whether a fatal refusal is printed as text on stderr (a person is
    /// watching) instead of as `app.output` events on the stream.
    refusals: bool,
    /// What stderr may show, for the waiting line (`cli-ux.md` §5.6).
    stderr_caps: Caps,
    /// The writes this emitter has made, so a waiting line knows whether anything came
    /// after it.
    writes: Writes,
}

impl Emitter {
    /// An emitter writing to `fd`, with the given format and minimum level.
    ///
    /// `color` is only consulted in [`LogFormat::Pretty`], and it is also what
    /// decides a fatal refusal's shape: a coloured stream is a terminal, and a
    /// terminal gets prose on stderr rather than JSON on stdout. [`Emitter::stdout`]
    /// makes the same decision from the stderr side of [`Colour`].
    pub fn new(fd: RawFd, format: LogFormat, level: Level, color: bool) -> Self {
        Self {
            fd,
            format,
            level,
            color,
            refusals: color && format != LogFormat::Json,
            stderr_caps: Caps::PLAIN,
            writes: Writes::default(),
        }
    }

    /// An emitter writing to stdout, coloured only when the process decided
    /// stdout should be.
    pub fn stdout(format: LogFormat, level: Level, colour: Colour) -> Self {
        Self {
            fd: libc::STDOUT_FILENO,
            format,
            level,
            color: colour.stdout,
            // A refusal goes where a *person* reads: stderr is the terminal's
            // stream, so `colour.stderr` — the TTY-and-not-dumb decision taken
            // once by the composition root — is the one that counts here, not
            // `colour.stdout`. A `json` boot keeps the events for its pipeline.
            refusals: colour.stderr && format != LogFormat::Json,
            stderr_caps: colour.stderr_caps,
            writes: Writes::default(),
        }
    }

    /// Whether this emitter's stream is the human format (§8.1).
    pub fn is_pretty(&self) -> bool {
        self.format == LogFormat::Pretty
    }

    /// What stderr may show: the waiting line asks it whether it can be rewritten.
    pub fn stderr_caps(&self) -> Caps {
        self.stderr_caps
    }

    /// The count of writes this emitter has made to its descriptor.
    pub fn writes(&self) -> &Writes {
        &self.writes
    }

    /// Whether a line of `level` passes this emitter's minimum level. Anything that is
    /// printed as information, and is not an event (a phase line, the banner), asks this
    /// rather than the level itself, so `-q` and `BLASTIT_LOG_LEVEL` hide it together.
    pub fn shows(&self, level: Level) -> bool {
        level >= self.level
    }

    /// Whether a fatal refusal from this emitter is text on stderr.
    pub fn refuses_in_text(&self) -> bool {
        self.refusals
    }

    /// Prints one of init's own events, if it passes the level filter.
    pub fn emit(&self, event: &Event) {
        if event.level() < self.level {
            return;
        }
        let line = match self.format {
            LogFormat::Json => encode_json(event),
            LogFormat::Pretty => encode_pretty(event, self.color),
        };
        self.write_line(&line);
    }

    /// Wraps one complete line of a child's output in `app.output` events and
    /// prints them (§8.1).
    pub fn emit_output(&self, pipe: &Pipe, line: &str) {
        let (component, stream) = match pipe {
            Pipe::Stdout { component, .. } => (*component, Stream::Stdout),
            Pipe::Stderr { component, .. } => (*component, Stream::Stderr),
            // Not app output; the caller should have used `forward`.
            Pipe::Events { component } => (*component, Stream::Stdout),
        };
        for event in split_app_output(
            component,
            pipe.route().map(str::to_string),
            None,
            stream,
            line,
        ) {
            if event.level() >= self.level {
                self.emit(&event);
            }
        }
    }

    /// Forwards one line that arrived on an *events* pipe (§8.1).
    ///
    /// The line is read back into its members, its `component` is overwritten
    /// from the pipe it came from, and its `route` too when the pipe implies
    /// one. An event already logged below the minimum level is dropped whole. A
    /// line that is not a JSON object is dropped with a warning event that
    /// carries no part of it: the line could contain anything, including a
    /// credential.
    ///
    /// In the JSON format — the hot path, one line per request — the members
    /// are restamped and reordered straight into a reused buffer with
    /// [`restamp_json_into`], so no `Value` tree and no per-event `String` is
    /// built. `pretty` is for a person at a terminal, not for every request, so
    /// it keeps the map-based path that also backs its field-dump fallback.
    pub fn forward(&self, pipe: &Pipe, line: &str) {
        let component = pipe.component();
        match self.format {
            LogFormat::Json => self.forward_json(pipe, line, component),
            LogFormat::Pretty => {
                let Some(mut value) = object_of(line) else {
                    self.dropped_line(component);
                    return;
                };
                value.insert("component".to_string(), Value::from(component.as_str()));
                if let Some(route) = pipe.route() {
                    value.insert("route".to_string(), Value::from(route));
                }
                if !self.wants(&value) {
                    return;
                }
                self.write_line(&pretty_line(&value, self.color));
            }
        }
    }

    /// Forwards one line in the JSON format, rebuilding it in a reused buffer.
    fn forward_json(&self, pipe: &Pipe, line: &str, component: Component) {
        FORWARDED_LINE.with(|buffer| {
            let mut buffer = buffer.borrow_mut();
            buffer.clear();
            match restamp_json_into(&mut buffer, line, component.as_str(), pipe.route()) {
                None => {
                    // Release the buffer before the warning, which writes a
                    // line of its own.
                    drop(buffer);
                    self.dropped_line(component);
                }
                Some(level) => {
                    if !passes(level, self.level) {
                        return;
                    }
                    buffer.push(b'\n');
                    self.writes.bump();
                    let _ = write_bytes(self.fd, &buffer);
                }
            }
        });
    }

    /// Drops one unreadable events-pipe line, with a warning that names only
    /// the component it came from and none of the line's own text.
    fn dropped_line(&self, component: Component) {
        self.emit(&Event::now(
            Component::Init,
            EventKind::ManifestWarning(ManifestWarning::new(format!(
                "{component}: dropped a line on the events pipe that is not a JSON object"
            ))),
        ));
    }

    /// Whether a forwarded event's `level` passes the filter.
    ///
    /// An event with no readable `level` is printed: it is more useful to see a
    /// malformed line than to lose it, and the level field is only compared,
    /// never interpreted.
    fn wants(&self, object: &Map<String, Value>) -> bool {
        match object.get("level").and_then(Value::as_str) {
            Some(text) => match text.parse::<Level>() {
                Ok(level) => level >= self.level,
                Err(_) => true,
            },
            None => true,
        }
    }

    /// Writes one line, with its newline, in a single `write`.
    fn write_line(&self, line: &str) {
        self.writes.bump();
        write_line(self.fd, line);
    }
}

/// Whether each of blastit's two streams should carry ANSI colour (`A-4`).
///
/// One value, decided once by the composition root ([`crate::term::colour`]) and
/// handed down: the event emitter takes [`Colour::stdout`], a refusal takes
/// [`Colour::stderr`]. Nothing asks a descriptor twice, and nothing below the
/// root reads `NO_COLOR` or `TERM`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Colour {
    /// The event stream, `--help`, `--version`.
    pub stdout: bool,
    /// Command-line refusals and every other word written to stderr.
    pub stderr: bool,
    /// `BLASTIT_LOG_FORMAT=json`, read once by the root: the event stream is JSON.
    pub json_log: bool,
    /// What stderr may show in full, for the waiting line (`cli-ux.md` §5.6).
    pub stderr_caps: Caps,
}

impl Colour {
    /// No colour anywhere: a capture that is not a terminal, and the value a
    /// JSON boot under no settings uses.
    pub const PLAIN: Self = Self {
        stdout: false,
        stderr: false,
        json_log: false,
        stderr_caps: Caps::PLAIN,
    };
}

/// The object a forwarded line is, or `None` when it is not a JSON object.
fn object_of(line: &str) -> Option<Map<String, Value>> {
    match serde_json::from_str::<Value>(line) {
        Ok(Value::Object(object)) => Some(object),
        _ => None,
    }
}

/// Whether the `level` a forwarded line carried passes the minimum level.
///
/// The same rule as [`Emitter::wants`], without a map: a missing or unreadable
/// level passes, so a malformed line is seen rather than lost.
fn passes(level: Option<&str>, minimum: Level) -> bool {
    match level {
        Some(text) => text.parse::<Level>().map_or(true, |level| level >= minimum),
        None => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `shows` is the minimum level and everything above it: at `warn`, an `info`
    /// line is hidden and `warn` and `error` print. Nothing is written, so no
    /// descriptor is needed.
    #[test]
    fn shows_is_the_minimum_level_and_everything_above_it() {
        let emitter = Emitter::new(-1, LogFormat::Pretty, Level::Warn, false);
        assert!(!emitter.shows(Level::Debug));
        assert!(!emitter.shows(Level::Info));
        assert!(emitter.shows(Level::Warn));
        assert!(emitter.shows(Level::Error));
    }
}
