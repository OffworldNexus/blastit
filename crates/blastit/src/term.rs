//! Terminal presentation, decided once per process image (§8.1, `A-4`, R19).
//!
//! Every image asks the same questions about its two descriptors — is stdout a
//! terminal, is stderr — and reads the variables an operator uses to forbid or
//! force colour, the locale and `COLUMNS`. Those answers become [`Facts`], plain
//! data, and `blastit-term` decides what each stream may show. This is the one
//! place those reads happen: [`Colour`] carries the decision to the emitter, the
//! help and the refusals, and nothing downstream asks again.

use std::io::IsTerminal;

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

/// The variables that decide presentation, read once.
struct Environment {
    no_color: Option<String>,
    clicolor_force: Option<String>,
    term: Option<String>,
    utf8_locale: bool,
    columns: Option<usize>,
    json_log: bool,
}

/// The capabilities of both streams, from the process's own descriptors and
/// environment.
///
/// `IsTerminal` is safe, and it is asked per descriptor: a redirect changes one
/// stream and not the other, so `blastit >out.txt` still has a terminal for its
/// refusals.
pub fn read() -> Streams {
    let environment = Environment::read();
    Streams {
        stdout: caps(&environment.facts(std::io::stdout().is_terminal())),
        stderr: caps(&environment.facts(std::io::stderr().is_terminal())),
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

    /// The facts of one stream. `TIOCGWINSZ` is not read yet (S2 needs it), so a
    /// terminal's width comes from `COLUMNS` alone.
    fn facts(&self, tty: bool) -> Facts {
        Facts {
            tty,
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
            winsize: None,
            choice: ColorChoice::Auto,
        }
    }
}

/// Whether a locale name says UTF-8, as `en_US.UTF-8` or `C.utf8` do.
fn names_utf8(locale: &str) -> bool {
    let upper = locale.to_ascii_uppercase();
    upper.contains("UTF-8") || upper.contains("UTF8")
}
