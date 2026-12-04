//! Restamping a forwarded line: its members are scanned as text, rewritten with
//! the pipe's `component` and `route`, and sorted by key without a parse.

/// Restamp and canonicalise one line forwarded from an events pipe.
///
/// init is the only writer to stdout, so it labels every event it forwards
/// with the `component` — and `route`, when the pipe implies one — of the pipe
/// it arrived on, never the payload's own (§8.1). It also decides the key
/// order: the line an operator reads has its members sorted by key, which is
/// what a `serde_json` `Map` (a `BTreeMap`) produced when this went through
/// one, and the output must not change. This writes that same line straight
/// into `out`, borrowing each member's text from `line` instead of building the
/// map: the members are copied in order, with `component` and `route` replaced
/// or inserted, and then sorted by key.
///
/// Returns the line's `level` member when it carried one, so the caller can
/// apply `BLASTIT_LOG_LEVEL` without reading the line twice, and [`None`] when
/// `line` is not a JSON object — the caller's cue to drop it with a warning.
///
/// Only lines this build's [`crate::encode_json`] wrote are expected here: an
/// events pipe belongs to http, scheduler or dbproxy, all of which encode with
/// this crate. The member values are copied verbatim, which is exact for them
/// because the encoder already writes each number and string the way
/// `serde_json` reads it back.
pub fn restamp_json_into<'a>(
    out: &mut Vec<u8>,
    line: &'a str,
    component: &str,
    route: Option<&str>,
) -> Option<Option<&'a str>> {
    let parsed = parse_members(line)?;
    let level = parsed
        .iter()
        .find(|member| member.key == "\"level\"")
        .and_then(|member| plain_string_value(member.value));

    let component_value = json_literal(component);
    let route_value = route.map(json_literal);

    let mut members: Vec<(&str, &str)> = Vec::with_capacity(parsed.len() + 2);
    let mut saw_component = false;
    let mut saw_route = false;
    for member in &parsed {
        let value = match member.key {
            "\"component\"" => {
                saw_component = true;
                component_value.as_str()
            }
            "\"route\"" => match route_value.as_deref() {
                Some(route) => {
                    saw_route = true;
                    route
                }
                // An events pipe implies no route, so the payload keeps its own.
                None => member.value,
            },
            _ => member.value,
        };
        members.push((member.key, value));
    }
    if !saw_component {
        members.push(("\"component\"", component_value.as_str()));
    }
    if let Some(route) = route_value.as_deref()
        && !saw_route
    {
        members.push(("\"route\"", route));
    }
    members.sort_unstable_by(|left, right| left.0.cmp(right.0));

    out.reserve(line.len() + component.len() + 16);
    out.push(b'{');
    for (index, (key, value)) in members.iter().enumerate() {
        if index > 0 {
            out.push(b',');
        }
        out.extend_from_slice(key.as_bytes());
        out.push(b':');
        out.extend_from_slice(value.as_bytes());
    }
    out.push(b'}');
    Some(level)
}

/// A guess at how many members an encoded line has, so the member list does not
/// grow a handful of times on every forwarded event. A line with more members
/// simply grows like any other `Vec`.
const MEMBERS_HINT: usize = 16;

/// One top-level member of a JSON object, as its source text.
struct Member<'a> {
    /// The key, with the surrounding quotes, as it appears in the source.
    key: &'a str,
    /// The value's raw text, as it appears in the source.
    value: &'a str,
}

/// The top-level members of a JSON object, or `None` when `line` is not one.
///
/// A scanner rather than a parse: every member keeps the text it had, so
/// nothing is normalised. Nesting is tracked so a comma or brace inside a
/// string, array or object does not end the member early.
fn parse_members(line: &str) -> Option<Vec<Member<'_>>> {
    let bytes = line.as_bytes();
    let mut index = skip_whitespace(bytes, 0);
    if bytes.get(index) != Some(&b'{') {
        return None;
    }
    index += 1;
    let mut members = Vec::with_capacity(MEMBERS_HINT);
    loop {
        index = skip_whitespace(bytes, index);
        if bytes.get(index) == Some(&b'}') {
            return Some(members);
        }
        if !members.is_empty() {
            if bytes.get(index) != Some(&b',') {
                return None;
            }
            index = skip_whitespace(bytes, index + 1);
        }
        if bytes.get(index) != Some(&b'"') {
            return None;
        }
        let key_end = scan_string(bytes, index)?;
        let key = &line[index..key_end];
        index = skip_whitespace(bytes, key_end);
        if bytes.get(index) != Some(&b':') {
            return None;
        }
        index = skip_whitespace(bytes, index + 1);
        let value_end = scan_value(bytes, index)?;
        members.push(Member {
            key,
            value: &line[index..value_end],
        });
        index = value_end;
    }
}

/// The index just past the whitespace starting at `index`.
fn skip_whitespace(bytes: &[u8], mut index: usize) -> usize {
    while matches!(
        bytes.get(index).copied(),
        Some(b' ' | b'\t' | b'\n' | b'\r')
    ) {
        index += 1;
    }
    index
}

/// The index just past the JSON string starting at `index`, which must be `"`.
fn scan_string(bytes: &[u8], mut index: usize) -> Option<usize> {
    index += 1;
    while let Some(&byte) = bytes.get(index) {
        match byte {
            b'\\' => index += 2,
            b'"' => return Some(index + 1),
            _ => index += 1,
        }
    }
    None
}

/// The index just past the JSON value starting at `index`.
fn scan_value(bytes: &[u8], index: usize) -> Option<usize> {
    match bytes.get(index)? {
        b'"' => scan_string(bytes, index),
        b'{' | b'[' => scan_container(bytes, index),
        // A number, `true`, `false` or `null`: everything up to the member's
        // end. The encoder writes no whitespace, so the end is the next comma
        // or brace at this level.
        _ => {
            let mut end = index;
            while !matches!(bytes.get(end).copied(), None | Some(b',' | b'}')) {
                end += 1;
            }
            // A member with no value at all (`{"a":}`) is not JSON.
            if end == index {
                return None;
            }
            Some(end)
        }
    }
}

/// The index just past the object or array starting at `index`, which must be
/// `{` or `[`.
fn scan_container(bytes: &[u8], index: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut index = index;
    while let Some(&byte) = bytes.get(index) {
        match byte {
            b'"' => index = scan_string(bytes, index)?,
            b'{' | b'[' => {
                depth += 1;
                index += 1;
            }
            b'}' | b']' => {
                depth = depth.checked_sub(1)?;
                index += 1;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => index += 1,
        }
    }
    None
}

/// The text inside a JSON string literal this build wrote.
///
/// The only values read this way are the enumerated names `level` and its
/// peers, which are ASCII and never escaped, so an escape means "not a value
/// this build knows" rather than something to decode.
fn plain_string_value(raw: &str) -> Option<&str> {
    let inner = raw.strip_prefix('"')?.strip_suffix('"')?;
    if inner.contains('\\') {
        None
    } else {
        Some(inner)
    }
}

/// A JSON string literal for `text`, with `serde_json`'s escaping.
fn json_literal(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_owned())
}
