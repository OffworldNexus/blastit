//! The `--learn` names and summary (`R28`, `§1.3`): how an unrouted request
//! becomes a view name and a path pattern, and the `learn:` line a run ends on.

use std::path::Path;

/// Builds the `learn:` summary line (`§1.3`), with the absolute manifest path.
///
/// Both counts are written in their own number — `1 route, 1 query added`,
/// `2 routes, 38 queries added` — because this is a sentence a developer reads,
/// and it is the one `docs/local.md` shows. `plural` is the same helper
/// `check.rs`'s `learn_line` uses, so the two entry points cannot drift.
fn summary_line(manifest: &Path, routes: usize, queries: usize) -> String {
    let path = crate::config::display_path(
        &std::path::absolute(manifest).unwrap_or_else(|_| manifest.to_path_buf()),
    );
    let route_noun = crate::check::plural(routes, "route");
    let query_noun = crate::check::plural(queries, "query");
    format!("learn: {routes} {route_noun}, {queries} {query_noun} added → {path}")
}

/// Prints the `learn:` summary line (`§1.3`).
///
/// It goes to stdout in `pretty` and to stderr under `BLASTIT_LOG_FORMAT=json`,
/// where stdout is the event stream alone (`§1.1`).
pub(super) fn print_summary(manifest: &Path, pretty: bool, routes: usize, queries: usize) {
    let summary = summary_line(manifest, routes, queries);
    if pretty {
        println!("{summary}");
    } else {
        eprintln!("{summary}");
    }
}

/// A `(name, path pattern)` for one unrouted request (`R28`).
///
/// The name is the first non-empty segment, lowercased, with runs outside
/// `[a-z0-9_-]` collapsed to `-` and every leading or trailing character
/// outside `[a-z0-9]` trimmed; `/` is `root`. Numeric and UUID segments become
/// the pattern placeholders `{id:int}` and `{id:uuid}`; everything else is
/// literal, because a quoted pattern in a `Blastfile` matches its bytes and
/// escapes nothing (`.` is a dot, not a wildcard).
pub(super) fn name_and_pattern(path: &str) -> (String, String) {
    let segments: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    if segments.is_empty() {
        return ("root".to_string(), "/".to_string());
    }
    let first = segments.first().copied().unwrap_or("");
    let mut name = String::new();
    for character in first.chars() {
        if character.is_ascii_alphanumeric() || character == '_' || character == '-' {
            name.push(character.to_ascii_lowercase());
        } else if !name.ends_with('-') {
            name.push('-');
        }
    }
    let name = name.trim_matches(|character: char| !character.is_ascii_alphanumeric());
    let name = if name.is_empty() { "route" } else { name };
    let mut pattern = String::from("/");
    for (index, segment) in segments.iter().enumerate() {
        if index > 0 {
            pattern.push('/');
        }
        pattern.push_str(&segment_pattern(segment));
    }
    (name.to_string(), pattern)
}

/// One path segment as a `Blastfile` pattern piece.
fn segment_pattern(segment: &str) -> String {
    if segment.chars().all(|character| character.is_ascii_digit()) {
        return "{id:int}".to_string();
    }
    if is_uuid(segment) {
        return "{id:uuid}".to_string();
    }
    segment.to_string()
}

/// Whether `segment` is shaped like a UUID.
fn is_uuid(segment: &str) -> bool {
    segment.len() == 36
        && segment.char_indices().all(|(at, character)| match at {
            8 | 13 | 18 | 23 => character == '-',
            _ => character.is_ascii_hexdigit(),
        })
}
