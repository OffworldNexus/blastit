//! Line layout: one canonical line per statement, with the comments it carries.

use super::*;
use crate::blastfile::syntax::{Cst, Element, NodeId, TriviaId};
use crate::blastfile::tokens::{TokenKind, TriviaKind};

// ---- lines ---------------------------------------------------------------

/// One line of a body: the tokens and nodes of one statement, and the comment
/// that shared the line or stood on it alone.
#[derive(Default)]
pub(super) struct Line {
    /// The tokens and nodes of the line, in source order, with their arena
    /// index (a node's id, for a node element).
    pub(super) elements: Vec<(NodeId, Element)>,
    /// The comment on this line, when there is one.
    pub(super) comment: Option<TriviaId>,
}

impl Line {
    /// True when the line holds neither a token nor a comment.
    pub(super) fn is_empty(&self) -> bool {
        self.elements.is_empty() && self.comment.is_none()
    }

    /// The line's only element, when it is a node: a statement that may span
    /// lines.
    pub(super) fn single_node(&self) -> Option<NodeId> {
        match self.elements.as_slice() {
            [(id, Element::Node { .. })] => Some(*id),
            _ => None,
        }
    }

    /// True when the comment starts on the same source line as the line's last
    /// token, which is what keeps a trailing comment on its line.
    pub(super) fn comment_trails(&self, cst: &Cst) -> bool {
        let Some(comment) = self.comment else {
            return false;
        };
        let end = match self.elements.last() {
            Some((_, Element::Token(token))) => cst.token_span(*token),
            Some((id, Element::Node { .. })) => {
                cst.last_token(*id).and_then(|token| cst.token_span(token))
            }
            _ => None,
        };
        end.is_some_and(|span| same_line(cst, span.end, comment))
    }
}

/// Splits a run of elements into lines at the separators that end a statement
/// (§6.6).
///
/// A `;` always ends one. A `Newline` does not when it follows a `,` or a `{`,
/// or when a `(` is still open: those three continue the statement, which is
/// what keeps `select a,` newline `b` on one line (§14.2's "lists … never
/// wrapped"). A `(` is always inside a `table_grant` node, so the third clause
/// is belt and braces for the grammar as it stands.
///
/// The separators themselves are dropped — the canonical layout writes a
/// newline and never a `;` — and each line keeps the comment that was written
/// on it.
pub(super) fn split_lines(
    cst: &Cst,
    elements: impl Iterator<Item = (NodeId, Element)>,
) -> Vec<Line> {
    let mut lines = Vec::new();
    let mut current = Line::default();
    // The last token seen, and how many `(` are open: §6.6's two conditions for
    // a `Newline` that continues rather than ends.
    let mut previous = None;
    let mut parentheses: u32 = 0;
    for (child, element) in elements {
        match element {
            Element::Trivia(id) => {
                if cst.trivia_kind(id) == Some(TriviaKind::Comment) {
                    current.comment = Some(id);
                }
            }
            Element::Token(id) => match cst.token_kind(id) {
                Some(TokenKind::Eof) => {}
                Some(TokenKind::Semi) => {
                    lines.push(std::mem::take(&mut current));
                    previous = None;
                }
                Some(TokenKind::Newline) => {
                    let continues = parentheses > 0
                        || matches!(previous, Some(TokenKind::Comma | TokenKind::LBrace));
                    if !continues {
                        lines.push(std::mem::take(&mut current));
                        previous = None;
                    }
                }
                Some(kind) => {
                    match kind {
                        TokenKind::LParen => parentheses = parentheses.saturating_add(1),
                        TokenKind::RParen => parentheses = parentheses.saturating_sub(1),
                        _ => {}
                    }
                    current.elements.push((child, element));
                    previous = Some(kind);
                }
                None => {}
            },
            Element::Node { .. } => {
                // A node's last token decides the continuation, so
                // `select products(id)` followed by a newline ends the line.
                previous = cst
                    .last_token(child)
                    .and_then(|token| cst.token_kind(token))
                    .or(previous);
                current.elements.push((child, element));
            }
        }
    }
    lines.push(current);
    lines
}
