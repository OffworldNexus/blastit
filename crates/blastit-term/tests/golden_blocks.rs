//! Golden renders of every S1 block, through an emulated terminal (`cli-ux.md` §7).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use blastit_term::blocks::{Fix, Link, Refusal, Warning};
use blastit_term::caps::{Caps, Glyphs};
use blastit_term::measure;
use blastit_term::text::{Line, Role, Span, Text};
use support::{caps, cell, cursor, rows, terminal};
use vt100::Color;

fn short_refusal() -> Refusal {
    Refusal {
        what: Text::new("what happened"),
        why: Some(Text::new("the reason")),
        fix: Some(Fix::Command(Text::new("blastit check"))),
    }
}

/// A named block, as a function of the caps it is given.
type Fixture = (&'static str, Box<dyn Fn(Caps) -> String>);

/// Every block at its fixture.
fn fixtures() -> Vec<Fixture> {
    vec![
        (
            "refusal",
            Box::new(|caps: Caps| short_refusal().render(caps)),
        ),
        (
            "warning",
            Box::new(|caps: Caps| {
                Warning {
                    what: Text::new("./handler.mjs is writable by group or others (mode 664)"),
                    why: Some(Text::new(
                        "production refuses an entry another user can change",
                    )),
                    fix: Some(Fix::Command(Text::new("chmod go-w ./handler.mjs"))),
                }
                .render(caps)
            }),
        ),
        (
            "link",
            Box::new(|caps: Caps| {
                Link {
                    url: Text::new("http://[::1]:18432"),
                }
                .render(caps)
            }),
        ),
        (
            "line",
            Box::new(|caps: Caps| {
                Line::new(vec![
                    Span::new(Role::Command, "blastit"),
                    Span::new(Role::Info, " check"),
                ])
                .render(caps)
            }),
        ),
    ]
}

#[test]
fn refusal_is_head_what_why_and_fix_at_80_columns() {
    let bytes = short_refusal().render(caps(Some(80), false, Glyphs::Unicode));
    assert_eq!(
        bytes,
        "error: what happened\n  why: the reason\n  fix: blastit check\n"
    );
    let parser = terminal(&bytes, 80);
    assert_eq!(
        rows(&parser)[..3].to_vec(),
        vec![
            "error: what happened",
            "  why: the reason",
            "  fix: blastit check"
        ]
    );
    assert_eq!(cursor(&parser), (3, 0));
}

#[test]
fn colour_marks_the_head_the_labels_and_the_command_and_not_the_words() {
    let bytes = short_refusal().render(caps(Some(80), true, Glyphs::Unicode));
    let parser = terminal(&bytes, 80);
    let head = cell(&parser, 0, 0);
    assert_eq!(head.fgcolor(), Color::Idx(1));
    assert!(head.bold(), "error: is bold");
    let what = cell(&parser, 0, 7);
    assert_eq!(what.fgcolor(), Color::Default);
    assert!(!what.bold(), "the what is plain");
    assert!(cell(&parser, 1, 2).dim(), "why: is faint");
    assert_eq!(
        cell(&parser, 2, 7).fgcolor(),
        Color::Idx(6),
        "the fix is cyan"
    );
    assert_eq!(cursor(&parser), (3, 0));
    let plain = terminal(
        &short_refusal().render(caps(Some(80), false, Glyphs::Unicode)),
        80,
    );
    assert_eq!(
        rows(&parser)[..3].to_vec(),
        rows(&plain)[..3].to_vec(),
        "colour changes no word"
    );
}

#[test]
fn warning_uses_the_warning_head_and_keeps_the_layout() {
    let warning = Warning {
        what: Text::new("./handler.mjs is writable by group or others (mode 664)"),
        why: Some(Text::new(
            "production refuses an entry another user can change",
        )),
        fix: Some(Fix::Command(Text::new("chmod go-w ./handler.mjs"))),
    };
    let bytes = warning.render(caps(Some(80), true, Glyphs::Ascii));
    let parser = terminal(&bytes, 80);
    assert_eq!(
        rows(&parser)[..3].to_vec(),
        vec![
            "warning: ./handler.mjs is writable by group or others (mode 664)",
            "  why: production refuses an entry another user can change",
            "  fix: chmod go-w ./handler.mjs",
        ]
    );
    let head = cell(&parser, 0, 0);
    assert_eq!(head.fgcolor(), Color::Idx(3));
    assert!(head.bold());
    assert_eq!(cursor(&parser), (3, 0));
}

#[test]
fn prose_wraps_at_40_columns_with_a_hanging_indent_and_fits_exactly() {
    let refusal = Refusal {
        what: Text::new("one two three four five six seven eight"),
        why: None,
        fix: None,
    };
    let bytes = refusal.render(caps(Some(40), false, Glyphs::Unicode));
    let parser = terminal(&bytes, 40);
    assert_eq!(
        rows(&parser)[..2].to_vec(),
        vec!["error: one two three four five six seven", "       eight"]
    );
    assert_eq!(cursor(&parser), (2, 0));
}

#[test]
fn prose_stays_on_one_line_at_80_and_at_120_columns() {
    let refusal = Refusal {
        what: Text::new("one two three four five six seven eight"),
        why: None,
        fix: None,
    };
    for width in [80, 120] {
        let bytes = refusal.render(caps(Some(width), false, Glyphs::Unicode));
        let parser = terminal(&bytes, width as u16);
        assert_eq!(
            rows(&parser)[0],
            "error: one two three four five six seven eight",
            "width {width}"
        );
        assert_eq!(cursor(&parser), (1, 0), "width {width}");
    }
}

#[test]
fn a_command_fix_is_never_wrapped_even_past_the_width() {
    let command = "blastit check --learn --dry-run --json --color never --preset compose-traefik";
    let refusal = Refusal {
        what: Text::new("the check cannot start"),
        why: None,
        fix: Some(Fix::Command(Text::new(command))),
    };
    let bytes = refusal.render(caps(Some(40), false, Glyphs::Ascii));
    assert!(
        bytes
            .lines()
            .any(|line| line == format!("  fix: {command}")),
        "the command is one line of the output: {bytes:?}"
    );
}

#[test]
fn a_link_is_shown_whole_in_the_link_role() {
    let link = Link {
        url: Text::new("http://[::1]:18432"),
    };
    assert_eq!(
        link.render(caps(Some(80), false, Glyphs::Unicode)),
        "http://[::1]:18432\n"
    );
    let bytes = link.render(caps(Some(80), true, Glyphs::Unicode));
    let parser = terminal(&bytes, 80);
    let first = cell(&parser, 0, 0);
    assert_eq!(first.fgcolor(), Color::Idx(6));
    assert!(first.underline());
    assert_eq!(cursor(&parser), (1, 0));
}

#[test]
fn a_line_keeps_its_roles_and_drops_its_outer_spaces() {
    let line = Line::new(vec![
        Span::new(Role::Command, "  blastit"),
        Span::new(Role::Info, " check  "),
    ]);
    let bytes = line.render(caps(Some(80), true, Glyphs::Unicode));
    let parser = terminal(&bytes, 80);
    assert_eq!(rows(&parser)[0], "blastit check");
    assert_eq!(cell(&parser, 0, 0).fgcolor(), Color::Idx(6));
    assert_eq!(cell(&parser, 0, 8).fgcolor(), Color::Default);
    assert_eq!(cursor(&parser), (1, 0));
}

#[test]
fn every_block_keeps_its_words_and_cursor_at_each_width_colour_and_glyph_set() {
    for (name, render) in fixtures() {
        for width in [40usize, 80, 120] {
            // A block wraps differently at each width, so each width has its own
            // plain reference: colour and glyphs must not change its words.
            let reference = render(caps(Some(width), false, Glyphs::Unicode));
            let reference_rows = rows(&terminal(&reference, width as u16));
            let count = reference.lines().count();
            for colour in [false, true] {
                for glyphs in [Glyphs::Unicode, Glyphs::Ascii] {
                    let bytes = render(caps(Some(width), colour, glyphs));
                    let parser = terminal(&bytes, width as u16);
                    let screen = rows(&parser);
                    let label = format!("{name} at {width} colour={colour} {glyphs:?}");
                    assert_eq!(cursor(&parser), (count as u16, 0), "cursor after {label}");
                    assert_eq!(
                        screen[..count].to_vec(),
                        reference_rows[..count].to_vec(),
                        "words of {label}"
                    );
                    for row in &screen[..count] {
                        assert!(
                            measure::width(row) <= width.min(80),
                            "{label}: {row:?} is wider than the stream"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn a_block_without_colour_has_no_coloured_cell() {
    for (name, render) in fixtures() {
        let bytes = render(caps(Some(80), false, Glyphs::Unicode));
        let parser = terminal(&bytes, 80);
        for row in 0..parser.screen().size().0 {
            for col in 0..80 {
                let cell = cell(&parser, row, col);
                assert_eq!(cell.fgcolor(), Color::Default, "{name} {row},{col}");
                assert!(
                    !cell.bold() && !cell.dim() && !cell.underline(),
                    "{name} {row},{col}"
                );
            }
        }
    }
}

#[test]
fn a_cjk_line_occupies_its_double_width_and_the_cursor_follows() {
    let line = Line::plain("漢字|");
    let parser = terminal(&line.render(caps(Some(80), false, Glyphs::Unicode)), 80);
    assert_eq!(rows(&parser)[0], "漢字|");
    assert_eq!(cell(&parser, 0, 4).contents(), "|");
    assert_eq!(cursor(&parser), (1, 0));
}
