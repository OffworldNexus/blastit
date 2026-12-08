//! The writers (R20): human text needs a `Human` token, the JSON document needs its
//! one `JsonSlot`, and the two never mix.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::cell::RefCell;

use blastit_term::caps::{Caps, Glyphs};
use blastit_term::out::{Out, Product, Sink};

fn plain() -> Caps {
    Caps {
        colour: false,
        glyphs: Glyphs::Ascii,
        width: None,
        rewrite: false,
    }
}

fn buffered() -> Sink {
    Sink::Buffer(RefCell::new(Vec::new()))
}

#[test]
fn human_mode_hands_out_a_human_token_and_no_json_slot() {
    let out = Out::new(buffered(), buffered(), plain(), plain(), Product::Human);
    let human = out.human().expect("human mode hands out Human");
    out.stdout(&human, "hi\n");
    out.stderr("warn\n");
    assert!(out.json().is_none(), "no JSON in human mode");
    assert_eq!(out.captured_stdout().unwrap(), b"hi\n");
    assert_eq!(out.captured_stderr().unwrap(), b"warn\n");
}

#[test]
fn json_mode_hands_out_one_slot_and_no_human_token() {
    let out = Out::new(buffered(), buffered(), plain(), plain(), Product::Json);
    assert!(out.human().is_none(), "no stdout text in JSON mode");
    let slot = out.json().expect("JSON mode hands out the slot");
    assert!(out.json().is_none(), "the slot is handed out once");
    slot.write("{}\n");
    out.stderr("tests said nothing\n");
    assert_eq!(out.captured_stdout().unwrap(), b"{}\n");
    assert_eq!(out.captured_stderr().unwrap(), b"tests said nothing\n");
}

#[test]
fn caps_are_kept_per_stream() {
    let wide = Caps {
        colour: true,
        glyphs: Glyphs::Unicode,
        width: Some(120),
        rewrite: true,
    };
    let out = Out::new(buffered(), buffered(), wide, plain(), Product::Human);
    assert_eq!(out.stdout_caps(), wide);
    assert_eq!(out.stderr_caps(), plain());
}
