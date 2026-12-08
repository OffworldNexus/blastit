//! Table layout at fixed widths (`cli-ux.md` §4.3, R7): the left column aligns by display
//! width, the last column wraps under its own first line, and a shortened cell carries
//! its ellipsis. These are the only layout cases outside the real-binary help goldens.

use blastit_term::caps::{Caps, Glyphs};
use blastit_term::table::{Column, Shrink, Table};
use blastit_term::text::Role;

/// Plain caps (no colour, ASCII glyphs) at `width` columns.
fn plain(width: usize) -> Caps {
    Caps {
        colour: false,
        glyphs: Glyphs::Ascii,
        width: Some(width),
        rewrite: false,
    }
}

/// The last column wraps greedily under its first line, indented past the fixed column.
#[test]
fn the_last_column_wraps_under_the_first_line_with_a_hanging_indent() {
    let mut table = Table::new(vec![Column::new(Role::Command), Column::new(Role::Info)]);
    table.row(&[
        "--preset NAME",
        "production defaults for a platform: digitalocean-paas, compose-traefik",
    ]);
    table.row(&["-q, --quiet", "only problems"]);
    let pad = " ".repeat(18);
    let expected = format!(
        "  --preset NAME   production defaults\n\
         {pad}for a platform:\n\
         {pad}digitalocean-paas,\n\
         {pad}compose-traefik\n\
         \x20 -q, --quiet     only problems\n"
    );
    assert_eq!(table.render(plain(40)), expected);
}

/// A cell wider than a shrinking column is cut at the end, with the ellipsis of the glyphs.
#[test]
fn a_shrinking_cell_is_cut_at_the_end_with_an_ellipsis() {
    let mut table = Table::new(vec![
        Column::new(Role::Info).shrinking(Shrink::End),
        Column::new(Role::Info),
    ]);
    table.row(&["abcdefghijklmnopqrstuvwxyz0123456789", "x"]);
    assert_eq!(table.render(plain(40)), "  abcdefghijklmn...   x\n");
}

/// Cut in the middle, both ends of the cell stay visible.
#[test]
fn a_middle_shrinking_cell_keeps_both_ends() {
    let mut table = Table::new(vec![
        Column::new(Role::Info).shrinking(Shrink::Middle),
        Column::new(Role::Info),
    ]);
    table.row(&["abcdefghijklmnopqrstuvwxyz0123456789", "x"]);
    assert_eq!(table.render(plain(40)), "  abcdefg...3456789   x\n");
}

/// Columns align by display width, so a wide character takes two columns.
#[test]
fn columns_align_by_display_width() {
    let mut table = Table::new(vec![Column::new(Role::Info), Column::new(Role::Info)]);
    table.row(&["漢字", "x"]);
    table.row(&["ab", "x"]);
    assert_eq!(table.render(plain(80)), "  漢字   x\n  ab     x\n");
}
