//! Line arithmetic: line endings, line starts and the blank-line checks an insertion needs.

/// The line ending the document uses, so an edit does not mix two.
pub(super) fn line_ending(source: &str) -> &'static str {
    match source.find('\n') {
        Some(at) if at > 0 && source.as_bytes().get(at - 1) == Some(&b'\r') => "\r\n",
        _ => "\n",
    }
}

/// The byte offset where the line holding `offset` starts.
pub(super) fn line_start(source: &str, offset: usize) -> usize {
    source
        .get(..offset)
        .and_then(|head| head.rfind('\n'))
        .map_or(0, |at| at.saturating_add(1))
}

/// The byte offset just after the line holding `offset`, newline included.
pub(super) fn line_end_after(source: &str, offset: usize) -> usize {
    source
        .get(offset..)
        .and_then(|rest| rest.find('\n'))
        .map_or(source.len(), |at| {
            offset.saturating_add(at).saturating_add(1)
        })
}

/// The leading spaces and tabs of the line holding `offset`.
pub(super) fn indent_of(source: &str, offset: usize) -> &str {
    let start = line_start(source, offset);
    let rest = source.get(start..).unwrap_or("");
    let trimmed = rest.trim_start_matches([' ', '\t']);
    rest.get(..rest.len().saturating_sub(trimmed.len()))
        .unwrap_or("")
}

/// The byte offset of the first non-space before `offset`.
pub(super) fn trim_spaces_before(source: &str, offset: usize) -> usize {
    source
        .get(..offset)
        .map(|head| head.trim_end_matches([' ', '\t']).len())
        .unwrap_or(offset)
}

/// The start of the run of comment-only lines that ends at `at`.
pub(super) fn comment_run_start(source: &str, mut at: usize) -> usize {
    while at > 0 {
        let end = at.saturating_sub(1);
        let start = line_start(source, end);
        let Some(line) = source.get(start..end) else {
            break;
        };
        if !line.trim_start().starts_with('#') {
            break;
        }
        at = start;
    }
    at
}

/// Whether the line starting at `at` is blank.
pub(super) fn blank_line_at(source: &str, at: usize) -> bool {
    source
        .get(at..)
        .and_then(|rest| rest.split('\n').next())
        .is_some_and(|line| line.trim().is_empty())
}

/// Whether the line above `at` is blank (true at the start of the file).
pub(super) fn previous_line_blank(source: &str, at: usize) -> bool {
    if at == 0 {
        return true;
    }
    let end = at.saturating_sub(1);
    let start = line_start(source, end);
    source
        .get(start..end)
        .is_some_and(|line| line.trim().is_empty())
}

/// Whether the document's last line is blank.
pub(super) fn last_line_blank(source: &str) -> bool {
    let trimmed = source.trim_end_matches(['\n', '\r']);
    match source.get(trimmed.len()..) {
        Some(tail) => tail.matches('\n').count() >= 2,
        None => false,
    }
}
