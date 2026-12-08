//! Hostile text through the escaping boundary (R18, `cli-ux.md` §6.1). Each input is
//! shown escaped, and none of them moves the cursor or colours the screen.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use blastit_term::blocks::Refusal;
use blastit_term::caps::Glyphs;
use blastit_term::text::Text;
use support::{caps, cell, cursor, rows, terminal};
use vt100::Color;

/// Each input, and the text it must show.
const HOSTILE: &[(&str, &str)] = &[
    ("\x1b[2J", "\\u{1b}[2J"),
    ("\x1b]52;c;SGVsbG8=\x07", "\\u{1b}]52;c;SGVsbG8=\\u{7}"),
    (
        "\x1b]8;;http://evil.example\x07docs\x1b]8;;\x07",
        "\\u{1b}]8;;http://evil.example\\u{7}docs\\u{1b}]8;;\\u{7}",
    ),
    ("a\rb", "a\\u{d}b"),
    ("x\u{202e}y", "x\\u{202e}y"),
    ("x\u{200f}y", "x\\u{200f}y"),
    ("\u{9b}31m", "\\u{9b}31m"),
    ("a\x7fb", "a\\u{7f}b"),
    ("\x1b[31mred", "\\u{1b}[31mred"),
    ("a      b", "a b"),
];

fn refusal_of(input: &str) -> Refusal {
    Refusal {
        what: Text::new(input),
        why: None,
        fix: None,
    }
}

#[test]
fn hostile_text_is_shown_escaped_and_never_moves_the_cursor() {
    for (input, shown) in HOSTILE {
        let bytes = refusal_of(input).render(caps(Some(80), true, Glyphs::Unicode));
        let parser = terminal(&bytes, 80);
        assert_eq!(
            rows(&parser)[0],
            format!("error: {shown}"),
            "input {input:?}"
        );
        assert_eq!(cursor(&parser), (1, 0), "cursor after {input:?}");
        for col in 7..80 {
            assert_eq!(
                cell(&parser, 0, col).fgcolor(),
                Color::Default,
                "{input:?} painted column {col}"
            );
        }
    }
}

#[test]
fn joiners_and_combining_marks_and_wide_text_pass_through_and_keep_the_cursor() {
    for input in ["a\u{200d}b", "e\u{301}x", "漢字"] {
        let bytes = refusal_of(input).render(caps(Some(80), false, Glyphs::Unicode));
        let parser = terminal(&bytes, 80);
        assert_eq!(
            rows(&parser)[0],
            format!("error: {input}"),
            "input {input:?}"
        );
        assert_eq!(cursor(&parser), (1, 0), "cursor after {input:?}");
    }
}

#[test]
fn a_hand_made_sgr_in_a_fix_is_shown_escaped_not_obeyed() {
    let refusal = Refusal {
        what: Text::new("ok"),
        why: None,
        fix: Some(blastit_term::blocks::Fix::Edit(Text::new(
            "\x1b[1;31mdo this\x1b[0m",
        ))),
    };
    let bytes = refusal.render(caps(Some(80), true, Glyphs::Unicode));
    let parser = terminal(&bytes, 80);
    assert_eq!(rows(&parser)[1], "  fix: \\u{1b}[1;31mdo this\\u{1b}[0m");
    assert_eq!(cell(&parser, 1, 7).fgcolor(), Color::Default);
    assert!(!cell(&parser, 1, 7).bold());
}

#[test]
fn text_constructors_trim_collapse_and_keep_what_verbatim_must() {
    assert_eq!(Text::new("  a \t b\n").as_str(), "a b");
    assert_eq!(Text::new("x\u{7}y").as_str(), "x\\u{7}y");
    assert_eq!(Text::fragment(" a ").as_str(), " a ");
    assert_eq!(Text::verbatim("  a  b").as_str(), "  a  b");
    assert_eq!(Text::verbatim("\tx").as_str(), "\\u{9}x");
}
