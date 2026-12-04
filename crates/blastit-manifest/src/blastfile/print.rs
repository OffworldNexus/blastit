//! The canonical layout (§14.2): one walk of the tree, no width computation.
//!
//! [`fmt`] is the formatter `blastit fmt` runs. It parses the source with the
//! one parser, walks the resulting tree once, and writes every token back with
//! canonical spacing: one directive per line, four spaces per block level, one
//! blank line between top-level sections, `, ` between list items, and a
//! newline where the author wrote `;` (§6.6). Nothing here computes a column or
//! wraps a line, and there is no second serialiser: the tree `lower` reads is
//! the tree this module writes (§4.2).
//!
//! Comments are elements of the tree, not text, so they survive (P2b): one that
//! stands on its own line is indented to the line it precedes, and one that
//! trails a directive stays on that line with one space before its `#`
//! (§14.2). A comment written inside a list, which the canonical layout never
//! wraps, has no line of its own; it is moved to the line above the statement
//! it belongs to, so it stays attached to the same statement and the output
//! stays a fixed point.
//!
//! A file that is already canonical comes back byte for byte (P2), and
//! `lower(parse(fmt(t)))` is `lower(parse(t))` (P3): the layout is the only
//! thing this module changes.

use super::MAX_SOURCE_BYTES;
use super::parser::parse;
use super::syntax::{Cst, Element, NodeId};
use super::tokens::TriviaKind;
use crate::error::{ManifestError, ManifestErrors};
mod block;
mod inline;
mod line;
use block::*;
use inline::*;
use line::*;

/// Four spaces per block level (§14.2).
const INDENT: &str = "    ";

/// Formats one `Blastfile` into the canonical layout (§14.2).
///
/// The source is parsed with the one parser, so every refusal is the ordinary
/// `line:col` one, and the output is written from the tree. The result is a
/// fixed point (`fmt(fmt(t)) == fmt(t)`) and parses to the same manifest
/// (`lower(fmt(t))` equals `lower(t)`), which is what makes
/// `blastit fmt --check` a CI gate rather than a diff generator.
///
/// The canonical text is **read back before it is returned** (R25): `fmt` never
/// hands a caller — or writes — a file the one reader refuses. The re-parse runs
/// under the same budgets as any other file, so a printer regression is a
/// refusal at the byte it broke, not a file that fails to boot later.
///
/// # Errors
///
/// Everything the parser refuses, [`ManifestError::TooLarge`] when the canonical
/// text would exceed `MAX_SOURCE_BYTES`: a file that formatting would grow past
/// the reader's own cap is refused rather than written (R25).
pub fn fmt(text: &str) -> Result<String, ManifestErrors> {
    format_with(text, write)
}

/// [`fmt`], with the layout step injected so a test can hand the postcondition a
/// printer that wrote the wrong bytes.
///
/// The production caller is [`fmt`] with [`write`]; the only other caller is the
/// module's own regression test, which proves that deleting the re-parse lets a
/// printer regression through. Nothing outside this module can reach it.
fn format_with(text: &str, layout: impl Fn(&Cst) -> String) -> Result<String, ManifestErrors> {
    let cst = parse(text)?;
    let formatted = layout(&cst);
    if formatted.len() > MAX_SOURCE_BYTES {
        return Err(ManifestError::TooLarge {
            bytes: formatted.len() as u64,
        }
        .into());
    }
    // R25: refuse canonical text the one parser cannot read back. A printer
    // regression is exactly this: text this module wrote that the reader
    // refuses. The check is a plain `parse`, so it is the same budget table
    // (`MAX_TOKENS`, `MAX_TRIVIA`, `MAX_BLOCK_DEPTH`) every other file goes
    // through.
    parse(&formatted)?;
    Ok(formatted)
}

/// The canonical text of one parsed document.
fn write(cst: &Cst) -> String {
    let mut out = String::with_capacity(cst.text().len().saturating_add(16));
    write_file(cst, &mut out);
    out
}

// ---- the file and its statements ----------------------------------------

/// Writes every top-level section, one blank line apart (§14.2).
///
/// A comment that stands between two sections belongs to the section after it,
/// so the blank line goes above the comment and the section follows it; a
/// comment after the last section keeps its own line, with no blank line of its
/// own, because nothing follows it to separate.
fn write_file(cst: &Cst, out: &mut String) {
    let lines = split_lines(cst, cst.child_elements(cst.root()));
    let last_section = lines.iter().rposition(|line| line.single_node().is_some());
    let mut blank_due = false;
    for (index, line) in lines.iter().enumerate() {
        if line.is_empty() {
            continue;
        }
        let section = line.single_node().is_some();
        let before_a_section = last_section.is_some_and(|last| index < last);
        if blank_due && (section || before_a_section) {
            out.push('\n');
        }
        write_line(cst, line, 0, out);
        blank_due = section;
    }
}

/// Writes one statement at `indent`, without its trailing newline.
///
/// The statement's own leading comments are written first, on their own lines,
/// and then the statement itself: its header, and its block when it has one.
fn write_statement(cst: &Cst, node: NodeId, indent: usize, out: &mut String) {
    write_leading_comments(cst, node, indent, out);
    let (text, hoisted) = statement_text(cst, node, indent);
    for comment in hoisted {
        push_indent(out, indent);
        out.push_str(comment);
        out.push('\n');
    }
    out.push_str(&text);
}

/// The canonical text of one statement, starting at its own indentation.
///
/// The second half of the pair is every comment that had no line of its own
/// inside the statement's header (a list the canonical layout never wraps); the
/// caller writes those above the statement.
fn statement_text(cst: &Cst, node: NodeId, indent: usize) -> (String, Vec<&str>) {
    let mut text = String::new();
    let mut hoisted = Vec::new();
    match split_block(cst, node) {
        Some((header, block)) => {
            push_indent(&mut text, indent);
            let (header_text, comments) = inline_text(cst, &header);
            hoisted.extend(comments);
            text.push_str(&header_text);
            text.push_str(" {");
            write_block_body(cst, &block, indent, &mut text);
        }
        None => {
            push_indent(&mut text, indent);
            let elements: Vec<(NodeId, Element)> = cst.child_elements(node).collect();
            let (line, comments) = inline_text(cst, &elements);
            hoisted.extend(comments);
            text.push_str(&line);
        }
    }
    (text, hoisted)
}

/// Writes the comments a node carries before its first token, one per line.
///
/// A comment in that position always stands on its own line: a comment ends the
/// line it is on, so the token after it is on a later one.
fn write_leading_comments(cst: &Cst, node: NodeId, indent: usize, out: &mut String) {
    for (_, element) in cst.child_elements(node) {
        match element {
            Element::Trivia(id) if cst.trivia_kind(id) == Some(TriviaKind::Comment) => {
                push_indent(out, indent);
                out.push_str(cst.trivia_text(id));
                out.push('\n');
            }
            Element::Trivia(_) => {}
            _ => return,
        }
    }
}

/// Writes one line of a body: its comment, its elements, and its trailing
/// comment, each on the line §14.2 gives it.
///
/// A comment that cannot stay on the statement's line — one that stood on a
/// line of its own, or one written inside a list the layout unwraps — goes
/// above the statement it belongs to, which keeps it attached to that statement
/// and keeps the output a fixed point.
fn write_line(cst: &Cst, line: &Line, indent: usize, out: &mut String) {
    let trailing = line.comment_trails(cst);
    if let Some(comment) = line.comment
        && !trailing
    {
        push_indent(out, indent);
        out.push_str(cst.trivia_text(comment));
        out.push('\n');
    }
    if line.elements.is_empty() {
        return;
    }
    if let Some(node) = line.single_node() {
        write_statement(cst, node, indent, out);
    } else {
        let (text, hoisted) = inline_text(cst, &line.elements);
        for comment in hoisted {
            push_indent(out, indent);
            out.push_str(comment);
            out.push('\n');
        }
        push_indent(out, indent);
        out.push_str(&text);
    }
    if trailing && let Some(comment) = line.comment {
        out.push(' ');
        out.push_str(cst.trivia_text(comment));
    }
    out.push('\n');
}
