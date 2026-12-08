//! The waiting line (`cli-ux.md` §5.6): the goldens of both `Phase` lines, the rule that a
//! starting line is rewritten only while nothing has been written after it, and the rule
//! that a started line wider than the terminal is never rewritten.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::cell::RefCell;
use std::time::Duration;

use blastit_term::blocks::Phase;
use blastit_term::caps::Glyphs;
use blastit_term::out::{Out, Product, Sink, Writes, rewrite_last_line};
use blastit_term::units::Elapsed;
use support::{caps, cell, cursor, rows, terminal};

fn starting() -> Phase {
    Phase::starting("node view")
}

fn started() -> Phase {
    Phase::started("node view", Elapsed(Duration::from_millis(1400)))
}

fn buffered() -> Sink {
    Sink::Buffer(RefCell::new(Vec::new()))
}

#[test]
fn the_two_lines_line_up_and_are_plain_without_colour() {
    let plain = caps(Some(80), false, Glyphs::Unicode);
    assert_eq!(starting().render(plain), "  starting  node view\n");
    assert_eq!(
        started().render(plain),
        "  started   node view in 1.4s\n",
        "the word column is the longest word plus two spaces"
    );
}

#[test]
fn colour_bolds_only_the_subject_and_the_words_stay_plain() {
    let coloured = caps(Some(80), true, Glyphs::Unicode);
    assert_eq!(
        starting().render(coloured),
        "  starting  \x1b[1mnode view\x1b[0m\n"
    );
    assert_eq!(
        started().render(coloured),
        "  started   \x1b[1mnode view\x1b[0m in 1.4s\n"
    );
}

#[test]
fn the_started_line_replaces_the_starting_one_on_one_screen_line() {
    let tty = caps(Some(80), true, Glyphs::Unicode);
    let out = Out::new(buffered(), buffered(), tty, tty, Product::Human);
    let writes = Writes::default();
    out.stderr(&starting().render(tty));
    let mark = writes.mark();
    let rewritten = rewrite_last_line(tty, &writes, mark, &started().render(tty))
        .expect("nothing was written since the starting line, so it can be rewritten");
    out.stderr(&rewritten);
    let bytes = String::from_utf8(out.captured_stderr().expect("a buffered stderr")).unwrap();
    let parser = terminal(&bytes, 80);
    assert_eq!(
        rows(&parser)[0],
        "  started   node view in 1.4s",
        "the screen shows the started line"
    );
    assert!(
        rows(&parser).iter().all(|row| !row.contains("starting")),
        "the starting line is gone from the screen: {:?}",
        rows(&parser)
    );
    assert_eq!(cursor(&parser), (1, 0), "the cursor is below the one line");
    assert!(
        cell(&parser, 0, 12).bold(),
        "the subject is bold on a coloured terminal"
    );
    assert!(!cell(&parser, 0, 2).bold(), "the state word is plain");
}

#[test]
fn a_write_after_the_starting_line_keeps_it_and_nothing_is_rewritten() {
    let tty = caps(Some(80), false, Glyphs::Unicode);
    let writes = Writes::default();
    let mark = writes.mark();
    writes.bump();
    assert!(
        rewrite_last_line(tty, &writes, mark, &started().render(tty)).is_none(),
        "an event between the two lines means the starting line stays"
    );
}

#[test]
fn a_started_line_wider_than_the_terminal_is_never_rewritten() {
    let writes = Writes::default();
    let mark = writes.mark();
    let narrow = caps(Some(20), false, Glyphs::Unicode);
    assert!(
        rewrite_last_line(narrow, &writes, mark, &started().render(narrow)).is_none(),
        "a line that wraps would leave its first row behind"
    );
    let wide = caps(Some(80), false, Glyphs::Unicode);
    assert!(
        rewrite_last_line(wide, &writes, mark, &started().render(wide)).is_some(),
        "the same line fits 80 columns"
    );
}
