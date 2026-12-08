//! Terminal presentation, decided once per process image (§8.1, `A-4`, R19).
//!
//! Every image asks the same questions about its two descriptors — is stdout a
//! terminal, how wide is stderr — and reads the variables an operator uses to forbid
//! or force colour, the locale and `COLUMNS`. Those answers become [`Facts`], plain
//! data, and `blastit-term` decides what each stream may show. This is the one place
//! those reads happen. The `--color` flag is part of the command line, so the reading
//! ([`read`]) and the decision ([`streams`]) are two steps: the facts are read once,
//! and the streams are decided once the flag is known. [`colour`] carries the decision
//! to the emitter, the help and the refusals, and nothing downstream asks again.

use std::io::IsTerminal;
use std::os::fd::AsFd;

use blastit_term::caps::{Caps, ColorChoice, Facts, caps};

use crate::logs::Colour;

/// What each stream may show, decided once.
#[derive(Debug, Clone, Copy)]
pub struct Streams {
    /// Stdout's capabilities.
    pub stdout: Caps,
    /// Stderr's capabilities.
    pub stderr: Caps,
    /// `BLASTIT_LOG_FORMAT=json`: the event stream is JSON, so refusals stay events.
    pub json_log: bool,
}

/// What the root reads once (R19): the variables, and what each descriptor is.
pub struct Presentation {
    environment: Environment,
    stdout: Terminal,
    stderr: Terminal,
}

/// What one descriptor is: a terminal or not, and the width it reports.
#[derive(Debug, Clone, Copy)]
struct Terminal {
    /// The descriptor is a terminal (`IsTerminal`).
    tty: bool,
    /// The width `TIOCGWINSZ` reports; `None` when it reports zero or fails.
    winsize: Option<usize>,
}

/// The variables that decide presentation, read once.
struct Environment {
    no_color: Option<String>,
    clicolor_force: Option<String>,
    term: Option<String>,
    utf8_locale: bool,
    columns: Option<usize>,
    json_log: bool,
}

/// Reads the environment, and what stdout and stderr are, once.
///
/// `IsTerminal` and `TIOCGWINSZ` are asked per descriptor: a redirect changes one
/// stream and not the other, so `blastit >out.txt` still has a terminal for its
/// refusals.
pub fn read() -> Presentation {
    Presentation {
        environment: Environment::read(),
        stdout: Terminal::of(std::io::stdout()),
        stderr: Terminal::of(std::io::stderr()),
    }
}

/// The capabilities of both streams, given the `--color` value the command line
/// carried (`Auto` when it carried none).
pub fn streams(presentation: &Presentation, choice: ColorChoice) -> Streams {
    let environment = &presentation.environment;
    Streams {
        stdout: caps(&environment.facts(&presentation.stdout, choice)),
        stderr: caps(&environment.facts(&presentation.stderr, choice)),
        json_log: environment.json_log,
    }
}

/// The colour decision of both streams, and the log format, in the form the
/// emitter and the stage constructors take.
pub fn colour(streams: &Streams) -> Colour {
    Colour {
        stdout: streams.stdout.colour,
        stderr: streams.stderr.colour,
        json_log: streams.json_log,
        stderr_caps: streams.stderr,
    }
}

impl Terminal {
    /// What `stream` is, and its `TIOCGWINSZ` width.
    fn of(stream: impl IsTerminal + AsFd) -> Self {
        Self {
            tty: stream.is_terminal(),
            winsize: rustix::termios::tcgetwinsize(&stream)
                .ok()
                .map(|size| usize::from(size.ws_col))
                .filter(|width| *width > 0),
        }
    }
}

impl Environment {
    /// Reads the variables, once.
    fn read() -> Self {
        let locale = ["LC_ALL", "LC_CTYPE", "LANG"]
            .into_iter()
            .find_map(|name| std::env::var(name).ok().filter(|value| !value.is_empty()));
        Self {
            no_color: std::env::var("NO_COLOR").ok(),
            clicolor_force: std::env::var("CLICOLOR_FORCE").ok(),
            term: std::env::var("TERM").ok(),
            utf8_locale: locale.is_some_and(|value| names_utf8(&value)),
            columns: std::env::var("COLUMNS")
                .ok()
                .and_then(|value| value.trim().parse().ok()),
            json_log: std::env::var_os("BLASTIT_LOG_FORMAT")
                .is_some_and(|format| format.to_str() == Some("json")),
        }
    }

    /// The facts of one stream: what it is, and the flag the line carried.
    fn facts(&self, terminal: &Terminal, choice: ColorChoice) -> Facts {
        Facts {
            tty: terminal.tty,
            no_color: self
                .no_color
                .as_deref()
                .is_some_and(|value| !value.is_empty()),
            clicolor_force: self
                .clicolor_force
                .as_deref()
                .is_some_and(|value| !value.is_empty() && value != "0"),
            term: self.term.clone(),
            utf8_locale: self.utf8_locale,
            columns: self.columns,
            winsize: terminal.winsize,
            choice,
        }
    }
}

/// Whether a locale name says UTF-8, as `en_US.UTF-8` or `C.utf8` do.
fn names_utf8(locale: &str) -> bool {
    let upper = locale.to_ascii_uppercase();
    upper.contains("UTF-8") || upper.contains("UTF8")
}
