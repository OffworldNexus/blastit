//! R4 as a table: the colour decision in rule order, and the width and glyph facts.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use blastit_term::caps::{ColorChoice, Facts, Glyphs, MAX_WIDTH, MIN_WIDTH, caps, colour_on};

fn facts(
    choice: ColorChoice,
    no_color: bool,
    clicolor_force: bool,
    term: Option<&str>,
    tty: bool,
) -> Facts {
    Facts {
        tty,
        no_color,
        clicolor_force,
        term: term.map(str::to_string),
        utf8_locale: true,
        columns: None,
        winsize: None,
        choice,
    }
}

#[test]
fn the_colour_rules_apply_in_order() {
    use ColorChoice::{Always, Auto, Never};
    // (flag, NO_COLOR, CLICOLOR_FORCE, TERM, tty) and the answer.
    let table = [
        // rule 1 beats everything
        (facts(Never, false, true, None, true), false),
        // rule 2 beats NO_COLOR, TERM=dumb and a pipe
        (facts(Always, true, false, Some("dumb"), false), true),
        // rule 3 beats CLICOLOR_FORCE
        (facts(Auto, true, true, None, true), false),
        // rule 4 beats CLICOLOR_FORCE
        (facts(Auto, false, true, Some("dumb"), true), false),
        // rule 5 forces colour on a pipe
        (facts(Auto, false, true, Some("xterm"), false), true),
        // rule 6: a terminal gets colour, a pipe does not
        (
            facts(Auto, false, false, Some("xterm-256color"), true),
            true,
        ),
        (facts(Auto, false, false, None, false), false),
        (facts(Auto, false, false, Some("dumb"), true), false),
        // rule 1 again, with CLICOLOR_FORCE set
        (facts(Never, false, true, None, true), false),
    ];
    for (facts, expected) in table {
        assert_eq!(colour_on(facts.choice, &facts), expected, "{facts:?}");
    }
}

#[test]
fn an_empty_no_color_is_not_a_rule_because_the_root_clears_it() {
    // The root sets `no_color` only for a non-empty NO_COLOR, so a Facts with the
    // flag clear colours a terminal.
    let terminal = facts(ColorChoice::Auto, false, false, None, true);
    assert!(colour_on(terminal.choice, &terminal));
}

#[test]
fn width_is_columns_then_the_terminal_and_is_clamped() {
    let mut value = facts(ColorChoice::Auto, false, false, None, true);
    value.columns = Some(100);
    value.winsize = Some(60);
    assert_eq!(caps(&value).width, Some(100), "COLUMNS beats the terminal");
    value.columns = None;
    assert_eq!(
        caps(&value).width,
        Some(60),
        "the terminal's size is the width without COLUMNS"
    );
    value.winsize = Some(0);
    assert_eq!(caps(&value).width, None, "a zero size is no width");
    value.winsize = Some(1000);
    assert_eq!(caps(&value).width, Some(MAX_WIDTH));
    value.winsize = None;
    value.columns = Some(5);
    assert_eq!(caps(&value).width, Some(MIN_WIDTH));
    value.columns = None;
    assert_eq!(caps(&value).width, None, "a terminal with no width is None");
}

#[test]
fn a_stream_that_is_not_a_terminal_has_no_width_and_no_rewrite() {
    let mut value = facts(ColorChoice::Auto, false, false, None, false);
    value.winsize = Some(90);
    let decided = caps(&value);
    assert_eq!(decided.width, None);
    assert!(!decided.rewrite);
    assert_eq!(decided.text_width(), 80);
}

#[test]
fn a_dumb_terminal_gets_ascii_and_no_rewrite() {
    let mut value = facts(ColorChoice::Auto, false, false, Some("dumb"), true);
    value.winsize = Some(120);
    let decided = caps(&value);
    assert_eq!(decided.glyphs, Glyphs::Ascii);
    assert!(!decided.rewrite);
    assert_eq!(decided.text_width(), 80, "prose stays at 80");
}

#[test]
fn a_non_utf8_locale_gets_ascii_glyphs() {
    let mut value = facts(ColorChoice::Auto, false, false, None, true);
    value.utf8_locale = false;
    assert_eq!(caps(&value).glyphs, Glyphs::Ascii);
    value.utf8_locale = true;
    assert_eq!(caps(&value).glyphs, Glyphs::Unicode);
}

#[test]
fn a_narrow_terminal_wraps_below_80_and_a_wide_one_stays_at_80() {
    let mut value = facts(ColorChoice::Auto, false, false, None, true);
    value.winsize = Some(40);
    assert_eq!(caps(&value).text_width(), 40);
    value.winsize = Some(120);
    assert_eq!(caps(&value).text_width(), 80);
}
