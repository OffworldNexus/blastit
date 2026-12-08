//! Widths, clusters, shortening and wrapping (`cli-ux.md` §4.3, R22). The width table is
//! written by hand, so a change in `unicode-width` shows up here.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use blastit_term::caps::Glyphs;
use blastit_term::measure::{clusters, truncate_end, truncate_middle, width, wrap};

/// Each sample and its width in columns: CJK and emoji are two, a combining mark is
/// zero, and a zero-width joiner adds nothing. A ZWJ emoji sequence is one glyph, two
/// columns wide, as modern terminals draw it; the policy is pinned here by hand.
const WIDTHS: &[(&str, usize)] = &[
    ("a", 1),
    ("漢", 2),
    ("漢字", 4),
    ("😀", 2),
    ("ｱ", 1),
    ("e\u{301}", 1),
    ("\u{301}", 0),
    ("a\u{200d}b", 2),
    ("👨\u{200d}👩\u{200d}👧", 2),
];

#[test]
fn the_fixed_codepoint_table_pins_every_width() {
    for (sample, expected) in WIDTHS {
        assert_eq!(width(sample), *expected, "width of {sample:?}");
    }
}

#[test]
fn a_mark_and_a_joined_character_stay_with_their_base() {
    assert_eq!(clusters("e\u{301}x"), vec!["e\u{301}", "x"]);
    assert_eq!(
        clusters("a\u{200d}b"),
        vec!["a\u{200d}b"],
        "a joiner binds the next character"
    );
    assert!(clusters("").is_empty());
}

#[test]
fn shortening_marks_the_cut_in_the_glyph_set_it_is_given() {
    assert_eq!(
        truncate_end("abcdefgh", 5, Glyphs::Ascii.ellipsis()),
        "ab..."
    );
    assert_eq!(
        truncate_end("漢字漢字", 5, Glyphs::Unicode.ellipsis()),
        "漢字…"
    );
    assert_eq!(truncate_end("short", 10, Glyphs::Ascii.ellipsis()), "short");
}

#[test]
fn a_middle_cut_keeps_both_ends_of_a_path() {
    assert_eq!(
        truncate_middle("/very/long/path/name.txt", 12, Glyphs::Unicode.ellipsis()),
        "/very/…e.txt"
    );
    assert_eq!(
        truncate_middle("/very/long/path/name.txt", 12, Glyphs::Ascii.ellipsis()),
        "/very....txt"
    );
}

#[test]
fn wrap_fills_each_line_and_hard_cuts_a_word_wider_than_its_line() {
    assert_eq!(wrap("one two three", 7, 5), vec!["one two", "three"]);
    assert_eq!(wrap("abcdefghij", 4, 4), vec!["abcd", "efgh", "ij"]);
    assert_eq!(wrap("", 10, 10), vec![""]);
    assert_eq!(wrap("a b c", 1, 1), vec!["a", "b", "c"]);
}
