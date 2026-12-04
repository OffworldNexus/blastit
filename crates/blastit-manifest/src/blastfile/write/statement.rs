//! Statement splices: the directive spans of a grant block and the one-statement edit.

use super::*;
use crate::blastfile::lower::DEFAULT_STORE;
use crate::blastfile::syntax::{Cst, Element, NodeId, NodeKind};
use crate::blastfile::tokens::TokenKind;
use crate::edit::EditError;

/// One `select`/`insert`/`update`/`delete`/`functions` statement's byte span:
/// from its keyword to the next statement's keyword (or the closing `}`).
///
/// A grant block's statements are keyword-led, so the next keyword is the end of
/// this one however the author wrapped a column list.
pub(super) fn directive_spans(cst: &Cst, block: NodeId) -> Result<Vec<(usize, usize)>, EditError> {
    let mut keywords: Vec<(usize, bool)> = Vec::new();
    let close = block_close(cst, block)?;
    for (id, element) in cst.child_elements(block) {
        match element {
            Element::Node {
                kind: NodeKind::Query,
                ..
            } => {
                // `query` is a node of its own (the keyword is inside it), so it
                // bounds a directive without being one this splice rewrites.
                let Some(token) = cst.first_token(id) else {
                    continue;
                };
                let Some(span) = cst.token_span(token) else {
                    return Err(EditError::Verification {
                        section: "the grant blocks",
                    });
                };
                keywords.push((span.start as usize, false));
            }
            Element::Token(token) => {
                if !matches!(cst.token_kind(token), Some(TokenKind::Word)) {
                    continue;
                }
                let word = cst.token_text(token);
                // Every statement ends at the next one, so `transactions` bounds
                // a directive even though it is not rewritten here.
                let replace = matches!(
                    word,
                    "select" | "insert" | "update" | "delete" | "functions"
                );
                if !replace && word != "transactions" {
                    continue;
                }
                let Some(span) = cst.token_span(token) else {
                    return Err(EditError::Verification {
                        section: "the grant blocks",
                    });
                };
                keywords.push((span.start as usize, replace));
            }
            Element::Node { .. } => {}
            Element::Trivia(_) => {}
        }
    }
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for (index, (start, replace)) in keywords.iter().copied().enumerate() {
        if !replace {
            continue;
        }
        let end = keywords
            .get(index + 1)
            .map(|(at, _)| *at)
            .unwrap_or(close)
            .min(close);
        if end > start {
            spans.push((start, end));
        }
    }
    Ok(spans)
}

/// The replacement for one statement: its whole line when it is alone on it,
/// else exactly the statement's span.
pub(super) fn statement_splice(source: &str, span: (usize, usize), text: &str) -> Splice {
    let (start, end) = span;
    // The span runs to the next statement, so its tail is whitespace: trim it
    // before asking which line the statement ends on.
    let trimmed_end = source
        .get(..end)
        .map(|head| head.trim_end().len())
        .unwrap_or(end)
        .max(start);
    let line = line_start(source, start);
    let line_end = line_end_after(source, trimmed_end);
    let alone = source
        .get(line..start)
        .is_some_and(|prefix| prefix.trim().is_empty())
        && source
            .get(trimmed_end..line_end)
            .is_some_and(|suffix| suffix.trim().is_empty());
    if alone {
        Splice::replace(line, line_end, text)
    } else {
        Splice::replace(start, end, text)
    }
}

/// The header of a grant: `postgres` for the unnamed block, else its store.
///
/// The unnamed block and a block naming `db` are the same store (§7.4), so the
/// editor writes the bare form for both: a view with no block gets
/// `postgres { … }`, which is what §14.5's table promises.
pub(super) fn store_head(store: Option<&str>) -> String {
    match store {
        Some(name) if name != DEFAULT_STORE => format!("postgres {name}"),
        _ => String::from("postgres"),
    }
}

/// Whether two store spellings name the same store (§7.4).
///
/// `postgres { … }` and `postgres db { … }` are one store, so a proposal for
/// either has to find the block the author wrote, not add a second one.
pub(super) fn same_store(found: Option<&str>, wanted: Option<&str>) -> bool {
    found.unwrap_or(DEFAULT_STORE) == wanted.unwrap_or(DEFAULT_STORE)
}

/// One `query` statement (§14.5's last two rows).
pub(super) fn query_statement(sql: &str) -> String {
    if sql.contains('\'') {
        format!("query \"{}\"", escape_string(sql))
    } else {
        format!("query '{sql}'")
    }
}

/// The body of a `"…"` string: §5.1's four escapes, so the reader accepts it.
pub(super) fn escape_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out
}

/// The `view` node with this name, if the document declares one.
pub(super) fn view_node(cst: &Cst, name: &str) -> Option<NodeId> {
    cst.views()
        .find(|view| cst.words(*view).nth(1) == Some(name))
}

/// The store a `postgres` grant names, `None` for the unnamed form (§7.4).
pub(super) fn grant_store(cst: &Cst, grant: NodeId) -> Option<&str> {
    cst.words(grant)
        .skip(1)
        .find(|word| *word != "unrestricted")
}

/// The byte offset of the `}` that closes `node`'s subtree.
pub(super) fn block_close(cst: &Cst, node: NodeId) -> Result<usize, EditError> {
    cst.last_token(node)
        .and_then(|token| cst.token_span(token))
        .map(|span| span.start as usize)
        .ok_or(EditError::Verification {
            section: "the views",
        })
}

/// Whether `node`'s block holds no statement at all.
///
/// Emptiness is per shape, because the two nodes the editor extends do not hold
/// the same children. A `view` also holds the `view` keyword, its name and its
/// `ViewHeader` node, so only a statement node is content: counting the header
/// would put a `;` in front of the first statement of an empty one-line view. A
/// `grant_block` holds its clauses as bare tokens (`transactions`, `functions`,
/// `select …`) and its statements as `Query` nodes, so anything but a brace or
/// trivia is content: counting only nodes would splice a second statement onto
/// `transactions` with no separator.
pub(super) fn block_is_empty(cst: &Cst, node: NodeId) -> bool {
    match cst.kind(node) {
        Some(NodeKind::View) => !cst.child_nodes(node).any(|child| {
            matches!(
                cst.kind(child),
                Some(
                    NodeKind::Grant
                        | NodeKind::Use
                        | NodeKind::Egress
                        | NodeKind::Prefork
                        | NodeKind::Body
                        | NodeKind::Endpoint
                )
            )
        }),
        _ => !cst.children(node).any(|element| match element {
            Element::Token(token) => !matches!(
                cst.token_kind(token),
                Some(TokenKind::LBrace | TokenKind::RBrace)
            ),
            Element::Trivia(_) => false,
            Element::Node { .. } => true,
        }),
    }
}
