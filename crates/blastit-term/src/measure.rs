//! Width arithmetic (`cli-ux.md` §4.3): display width, cuts that never split a
//! character from the marks on it, shortening with an ellipsis, and word wrap.
//! Widths come from `unicode-width`; `tests/golden_width.rs` pins the cases that
//! matter, so a change in that table shows up as a failing test.

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// The zero-width joiner, which joins the character after it to the one before.
const ZWJ: char = '\u{200D}';

/// The display width of `text` in columns.
pub fn width(text: &str) -> usize {
    text.width()
}

/// Splits `text` into clusters that are only ever cut whole: a character with the
/// zero-width marks after it, and a joiner with the character it joins. This
/// approximates extended grapheme clusters without a segmentation table.
pub fn clusters(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    for end in cluster_ends(text) {
        out.push(&text[start..end]);
        start = end;
    }
    out
}

/// Shortens `text` to at most `max` columns, ending with `ellipsis`.
pub fn truncate_end(text: &str, max: usize, ellipsis: &str) -> String {
    if width(text) <= max {
        return text.to_string();
    }
    let mark = width(ellipsis);
    if max < mark {
        return text[..prefix_len(text, max)].to_string();
    }
    format!("{}{ellipsis}", &text[..prefix_len(text, max - mark)])
}

/// Shortens `text` to at most `max` columns by cutting its middle, so both the
/// start and the end stay visible. `ellipsis` marks the cut.
pub fn truncate_middle(text: &str, max: usize, ellipsis: &str) -> String {
    if width(text) <= max {
        return text.to_string();
    }
    let mark = width(ellipsis);
    if max < mark {
        return text[..prefix_len(text, max)].to_string();
    }
    let room = max - mark;
    let head_end = prefix_len(text, room.div_ceil(2));
    let tail_start = suffix_start(text, room / 2).max(head_end);
    format!("{}{ellipsis}{}", &text[..head_end], &text[tail_start..])
}

/// Word-wraps `text`. The first line has `first` columns and every later line has
/// `rest`; the caller adds any indent to the later lines. A word wider than its line
/// is cut between clusters. The result always has at least one line.
pub fn wrap(text: &str, first: usize, rest: usize) -> Vec<String> {
    let rest = rest.max(1);
    let mut budget = first.max(1);
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut used = 0;
    for word in text.split(' ').filter(|word| !word.is_empty()) {
        let word_width = width(word);
        let gap = usize::from(!current.is_empty());
        if used + gap + word_width <= budget {
            if gap == 1 {
                current.push(' ');
            }
            current.push_str(word);
            used += gap + word_width;
            continue;
        }
        if !current.is_empty() {
            lines.push(std::mem::take(&mut current));
            used = 0;
            budget = rest;
        }
        if word_width <= budget {
            current.push_str(word);
            used = word_width;
            continue;
        }
        for cluster in clusters(word) {
            let cluster_width = width(cluster);
            if used + cluster_width > budget && !current.is_empty() {
                lines.push(std::mem::take(&mut current));
                used = 0;
                budget = rest;
            }
            current.push_str(cluster);
            used += cluster_width;
        }
    }
    lines.push(current);
    lines
}

/// The byte offset where each cluster of `text` ends.
fn cluster_ends(text: &str) -> Vec<usize> {
    let mut ends = Vec::new();
    let mut joined = false;
    for (index, c) in text.char_indices() {
        let attaches = joined || c.width().unwrap_or(0) == 0;
        if index > 0 && !attaches {
            ends.push(index);
        }
        joined = c == ZWJ;
    }
    if !text.is_empty() {
        ends.push(text.len());
    }
    ends
}

/// The byte length of the longest run of clusters from the start that fits in `budget`.
fn prefix_len(text: &str, budget: usize) -> usize {
    let mut used = 0;
    let mut end = 0;
    for cluster_end in cluster_ends(text) {
        let cluster_width = width(&text[end..cluster_end]);
        if used + cluster_width > budget {
            break;
        }
        used += cluster_width;
        end = cluster_end;
    }
    end
}

/// The byte offset where the longest run of clusters from the end that fits in
/// `budget` starts.
fn suffix_start(text: &str, budget: usize) -> usize {
    let ends = cluster_ends(text);
    let mut used = 0;
    let mut start = text.len();
    for (index, &end) in ends.iter().enumerate().rev() {
        let begin = if index == 0 { 0 } else { ends[index - 1] };
        let cluster_width = width(&text[begin..end]);
        if used + cluster_width > budget {
            break;
        }
        used += cluster_width;
        start = begin;
    }
    start
}
