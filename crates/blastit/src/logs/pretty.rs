//! The human form of a forwarded line (§8.1): the event's own pretty encoding
//! when this build can read it back, and a field dump when it cannot.

use serde_json::{Map, Value};

/// The pretty line for a forwarded event (§8.1).
///
/// Every event a component emits has a human form, and that form is written
/// once — by [`blastit_events::encode_pretty`], which is what init's *own*
/// events are rendered with — so a forwarded line is read back into the event
/// it came from and rendered the same way. A line this build cannot read (an
/// `event` name it does not know, a member that is not what the encoder writes)
/// falls back to [`render_pretty`]'s field dump, which is what every event used
/// to get: nothing is lost, the fields are all there in the order they arrived.
pub(super) fn pretty_line(value: &Map<String, Value>, color: bool) -> String {
    match serde_json::to_string(value)
        .ok()
        .and_then(|line| blastit_events::decode_json(&line))
    {
        Some(event) => blastit_events::encode_pretty(&event, color),
        None => render_pretty(value, color),
    }
}

/// `HH:MM:SS.mmm LEVEL event key=value …`: the field dump a forwarded line
/// that cannot be read back into an event gets.
///
/// It is the fallback of [`pretty_line`], for a line this build does not know:
/// an `event` a newer component emitted, or members that are not the ones the
/// encoder writes. Showing every field, in the order they arrived, is more
/// useful than dropping the line — and the timestamp is the event's own, so the
/// line keeps the time the component stamped it with.
pub fn render_pretty(value: &Map<String, Value>, color: bool) -> String {
    let clock = value
        .get("ts")
        .and_then(Value::as_str)
        .and_then(clock_of)
        .unwrap_or_else(|| "00:00:00.000".to_string());
    let level = value
        .get("level")
        .and_then(Value::as_str)
        .unwrap_or("info")
        .to_ascii_uppercase();
    let event = blastit_events::escape_inline(
        value
            .get("event")
            .and_then(Value::as_str)
            .unwrap_or("event"),
    );
    let mut line = String::with_capacity(128);
    if color {
        line.push_str(colour_of(&level));
    }
    line.push_str(&clock);
    line.push(' ');
    // The level and the event name come from the line too, so they are escaped
    // for printing the same way every value is: only the colour decision reads
    // the raw level.
    line.push_str(&format!("{:<6}", blastit_events::escape_inline(&level)));
    if color {
        line.push_str("\u{1b}[0m");
        line.push_str("\u{1b}[1m");
    }
    line.push_str(&format!("{event:<12}"));
    if color {
        line.push_str("\u{1b}[0m");
    }
    for (key, item) in value {
        if matches!(key.as_str(), "ts" | "level" | "event") {
            continue;
        }
        line.push(' ');
        line.push_str(&blastit_events::escape_inline(key));
        line.push('=');
        line.push_str(&render_value(item));
    }
    line
}

/// `14:02:11.384` out of `2026-10-25T14:02:11.384Z`.
fn clock_of(ts: &str) -> Option<String> {
    let (_, rest) = ts.split_once('T')?;
    let clock = rest.get(..12)?;
    if clock.as_bytes().get(2) == Some(&b':') {
        Some(clock.to_string())
    } else {
        None
    }
}

/// The ANSI colour a level is printed in.
fn colour_of(level: &str) -> &'static str {
    match level {
        "DEBUG" => "\u{1b}[2m",
        "WARN" => "\u{1b}[33m",
        "ERROR" => "\u{1b}[31m",
        _ => "\u{1b}[32m",
    }
}

/// One JSON value as it appears in a `key=value` pair.
///
/// Every value here comes from a line a component wrote, which means it can
/// carry application data — a path, a header, a statement, a line of app output.
/// A control character in one of them is escaped, exactly as the human form
/// escapes it: a raw `\n` would make one event look like two lines, and a raw
/// `\u{1b}[2J` would let a view redraw the operator's terminal (or hide what it
/// wrote from whatever reads the log).
fn render_value(value: &Value) -> String {
    match value {
        Value::String(text) => blastit_events::escape_inline(text),
        Value::Array(items) => items.iter().map(render_value).collect::<Vec<_>>().join(","),
        other => other.to_string(),
    }
}
