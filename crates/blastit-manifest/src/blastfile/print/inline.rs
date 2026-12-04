//! Inline layout: the spacing between the tokens of a statement's text.

use super::*;
use crate::blastfile::syntax::{Cst, Element, NodeId};
use crate::blastfile::tokens::{TokenKind, TriviaKind};

// ---- inline text ---------------------------------------------------------

/// The canonical text of a header or a line, plus the comments it had to hoist.
pub(super) fn inline_text<'a>(
    cst: &'a Cst,
    elements: &[(NodeId, Element)],
) -> (String, Vec<&'a str>) {
    let mut text = String::new();
    let mut hoisted = Vec::new();
    let mut previous = None;
    write_inline(cst, elements, &mut previous, &mut text, &mut hoisted);
    (text, hoisted)
}

/// Writes elements on one line, one space between tokens except where §14.2's
/// list rules say otherwise.
///
/// `previous` is the kind of the last token written, so a nested node — a
/// pattern, a table grant — continues the spacing of the line it sits in
/// instead of restarting it. Separators are dropped: a list is never wrapped.
fn write_inline<'a>(
    cst: &'a Cst,
    elements: &[(NodeId, Element)],
    previous: &mut Option<TokenKind>,
    out: &mut String,
    hoisted: &mut Vec<&'a str>,
) {
    for (child, element) in elements {
        match element {
            Element::Trivia(id) => {
                if cst.trivia_kind(*id) == Some(TriviaKind::Comment) {
                    hoisted.push(cst.trivia_text(*id));
                }
            }
            Element::Token(id) => {
                let Some(kind) = cst.token_kind(*id) else {
                    continue;
                };
                if is_separator(kind) || kind == TokenKind::Eof {
                    continue;
                }
                if needs_space(*previous, kind) {
                    out.push(' ');
                }
                out.push_str(cst.token_text(*id));
                *previous = Some(kind);
            }
            Element::Node { .. } => {
                let nested: Vec<(NodeId, Element)> = cst.child_elements(*child).collect();
                write_inline(cst, &nested, previous, out, hoisted);
            }
        }
    }
}

/// Whether `current` needs a space before it, given the token before it.
///
/// §14.2's list rules: `, ` between items, no space before a `,` or a `)`, none
/// after a `(` or a `.`, and no space before a `(` — so a table grant reads
/// `products(id, name)` and a qualified function reads `pg_catalog.unaccent`.
fn needs_space(previous: Option<TokenKind>, current: TokenKind) -> bool {
    !matches!(
        (previous, current),
        (None, _)
            | (
                _,
                TokenKind::Comma | TokenKind::RParen | TokenKind::LParen | TokenKind::Dot
            )
            | (Some(TokenKind::LParen | TokenKind::Dot), _)
    )
}

/// True for the two tokens that end a statement (§6.6).
fn is_separator(kind: TokenKind) -> bool {
    matches!(kind, TokenKind::Newline | TokenKind::Semi)
}

/// Writes `indent` block levels of four spaces.
pub(super) fn push_indent(out: &mut String, indent: usize) {
    for _ in 0..indent {
        out.push_str(INDENT);
    }
}
