//! Block layout: a block's braces, its body, and the comments that sit on its lines.

use super::*;
use crate::blastfile::syntax::{Cst, Element, NodeId, NodeKind, TokenId, TriviaId};
use crate::blastfile::tokens::TokenKind;

// ---- blocks --------------------------------------------------------------

/// A node's block: the `{` that opened it and the elements between it and its
/// `}`.
pub(super) struct Block {
    /// The `{` token, for the comment that shares its line.
    open: TokenId,
    /// The elements between `{` and `}`, in source order.
    body: Vec<(NodeId, Element)>,
}

/// Splits `node` into its header elements and its block, when it has one.
///
/// A block is either a child node — a store, a grant or an endpoint block,
/// whose braces are its own children — or the `{` … `}` token run of a `trait`,
/// a `view`, a `static` or an `entrypoint python` block. The header is
/// everything before it, which is what the canonical layout keeps on one line.
pub(super) fn split_block(cst: &Cst, node: NodeId) -> Option<(Vec<(NodeId, Element)>, Block)> {
    let elements: Vec<(NodeId, Element)> = cst.child_elements(node).collect();
    let mut found = None;
    for (index, (child, element)) in elements.iter().enumerate() {
        match element {
            Element::Node { kind, .. }
                if matches!(
                    *kind,
                    NodeKind::StoreBlock | NodeKind::GrantBlock | NodeKind::EndpointBlock
                ) =>
            {
                found = Some((index, Some(*child)));
                break;
            }
            Element::Token(id) if cst.token_kind(*id) == Some(TokenKind::LBrace) => {
                found = Some((index, None));
                break;
            }
            _ => {}
        }
    }
    let (index, child) = found?;
    let inner: Vec<(NodeId, Element)> = match child {
        Some(child) => cst.child_elements(child).collect(),
        None => elements.iter().skip(index).cloned().collect(),
    };
    let (open, body) = braces(cst, &inner)?;
    let header = elements.iter().take(index).cloned().collect();
    Some((header, Block { open, body }))
}

/// The `{` token and the elements between it and the matching `}`.
pub(super) fn braces(
    cst: &Cst,
    elements: &[(NodeId, Element)],
) -> Option<(TokenId, Vec<(NodeId, Element)>)> {
    let is_brace = |element: &(NodeId, Element), kind: TokenKind| match element {
        (_, Element::Token(id)) => cst.token_kind(*id) == Some(kind),
        _ => false,
    };
    let open_at = elements
        .iter()
        .position(|element| is_brace(element, TokenKind::LBrace))?;
    let close_at = elements
        .iter()
        .rposition(|element| is_brace(element, TokenKind::RBrace))?;
    let open = match elements.get(open_at) {
        Some((_, Element::Token(id))) => *id,
        _ => return None,
    };
    let body = elements
        .iter()
        .skip(open_at.saturating_add(1))
        .take(close_at.saturating_sub(open_at.saturating_add(1)))
        .cloned()
        .collect();
    Some((open, body))
}

/// Writes `{`'s line ending and a block's body at `indent + 1`, then `}` at
/// `indent`.
///
/// The body is one line per statement: blank lines inside a block are dropped,
/// and an empty block is `{` newline `}` (§14.2).
pub(super) fn write_block_body(cst: &Cst, block: &Block, indent: usize, out: &mut String) {
    let lines = split_lines(cst, block.body.iter().cloned());
    let mut skip = 0;
    if let Some(first) = lines.first()
        && first.elements.is_empty()
        && let Some(comment) = first.comment
        && shares_line(cst, block.open, comment)
    {
        // `view v "/x" { # note`: the comment trails the header line, so it
        // stays on it rather than moving inside the block.
        out.push(' ');
        out.push_str(cst.trivia_text(comment));
        skip = 1;
    }
    out.push('\n');
    for line in lines.iter().skip(skip) {
        if line.is_empty() {
            continue;
        }
        write_line(cst, line, indent.saturating_add(1), out);
    }
    push_indent(out, indent);
    out.push('}');
}

/// True when `comment` starts on the same source line as the token `after`.
fn shares_line(cst: &Cst, after: TokenId, comment: TriviaId) -> bool {
    cst.token_span(after)
        .is_some_and(|span| same_line(cst, span.end, comment))
}

/// True when `comment` starts on the same source line as the byte `end`.
pub(super) fn same_line(cst: &Cst, end: u32, comment: TriviaId) -> bool {
    match cst.trivia_span(comment) {
        Some(span) if span.start >= end => cst
            .text()
            .as_bytes()
            .get(end as usize..span.start as usize)
            .is_none_or(|between| !between.contains(&b'\n')),
        _ => false,
    }
}
