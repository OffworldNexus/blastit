//! Shared helpers for the golden tests. The emulator is the terminal: each render is
//! fed to a `vt100` parser of the width under test, and the tests read the screen back.
#![allow(dead_code)]

use blastit_term::caps::{Caps, Glyphs};
use vt100::{Cell, Parser};

/// Caps for one stream. A terminal of `width` columns is given as `Some`.
pub fn caps(width: Option<usize>, colour: bool, glyphs: Glyphs) -> Caps {
    Caps {
        colour,
        glyphs,
        width,
        rewrite: width.is_some(),
    }
}

/// Feeds `bytes` to an emulated terminal `cols` wide. A terminal's line discipline
/// turns every LF into CRLF (ONLCR), so the bytes are translated the same way.
pub fn terminal(bytes: &str, cols: u16) -> Parser {
    let mut parser = Parser::new(60, cols, 0);
    parser.process(bytes.replace('\n', "\r\n").as_bytes());
    parser
}

/// The screen as text, one string per row, with trailing blanks removed. A wide
/// character takes one string slot, as on a real screen.
pub fn rows(parser: &Parser) -> Vec<String> {
    let screen = parser.screen();
    let (height, width) = screen.size();
    (0..height)
        .map(|row| {
            let mut line = String::new();
            for col in 0..width {
                let Some(cell) = screen.cell(row, col) else {
                    continue;
                };
                if cell.is_wide_continuation() {
                    continue;
                }
                if cell.has_contents() {
                    line.push_str(cell.contents());
                } else {
                    line.push(' ');
                }
            }
            line.trim_end().to_string()
        })
        .collect()
}

/// The cursor as `(row, col)`.
pub fn cursor(parser: &Parser) -> (u16, u16) {
    parser.screen().cursor_position()
}

/// The cell at `row` and `col`, which must exist.
pub fn cell(parser: &Parser, row: u16, col: u16) -> &Cell {
    parser
        .screen()
        .cell(row, col)
        .unwrap_or_else(|| panic!("no cell at {row},{col}"))
}
