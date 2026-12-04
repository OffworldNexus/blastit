//! Text for messages: escaping control bytes, clipping long values and naming a regex refusal.

use std::fmt;
use std::fmt::Write as _;

/// Longest value quoted in an error message before it is cut short.
pub(crate) const MAX_QUOTED_CHARS: usize = 120;

/// Escapes control characters, so a name or a path never breaks a line.
///
/// This is the CLI's renderer for the one thing the crate never quotes — the
/// path a caller passed in — so it is public rather than crate-private (§18).
pub fn escape_control(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            character if character.is_control() => {
                let _ = write!(out, "\\u{{{:x}}}", character as u32);
            }
            character => out.push(character),
        }
    }
    out
}

/// Renders a name, path or pattern for an error message: control characters
/// escaped and long values cut to 120 characters, without the surrounding
/// quotes the caller adds.
///
/// §18's one line is this function, so a caller that renders a path or a
/// message of its own calls it rather than keeping a second copy.
pub fn clipped(value: &str) -> String {
    let cut = value.char_indices().nth(MAX_QUOTED_CHARS).map(|(at, _)| at);
    let mut out = String::with_capacity(value.len() + 1);
    match cut {
        Some(at) => {
            out.push_str(&escape_control(value.get(..at).unwrap_or("")));
            out.push('…');
        }
        None => out.push_str(&escape_control(value)),
    }
    out
}

/// Renders a name, path or pattern for an error message: quoted, with control
/// characters escaped and long values cut to [`MAX_QUOTED_CHARS`] characters.
pub(crate) fn quoted(value: impl fmt::Display) -> String {
    format!("\"{}\"", clipped(&value.to_string()))
}

/// A regex compile failure as a single line: the `regex` crate reports syntax
/// errors with a source excerpt, and the last line is the actual problem.
pub(crate) fn regex_message(error: &regex::Error) -> String {
    let text = error.to_string();
    let last = text
        .lines()
        .last()
        .map_or(text.as_str(), |line| line)
        .trim();
    escape_control(last)
}
