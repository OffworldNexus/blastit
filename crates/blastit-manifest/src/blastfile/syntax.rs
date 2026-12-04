//! The one tree every reader walks: the lossless CST arena (§14.1).
//!
//! A [`Cst`] is an arena of [`Element`]s in source order. A node names the
//! range of its children, and a token or trivia element names a byte span of
//! the source the tree owns. The parser builds it in one pre-order pass, so a
//! node's children are contiguous and ordered and a walk from [`Cst::root`]
//! visits every element exactly once. Every source byte is in exactly one
//! token or trivia span, which is what makes [`print_lossless`] return the
//! original text byte for byte (P1, §14.3).
//!
//! There is no second AST: `lower` and the printer
//! read this arena through the accessors below, and the node
//! kinds are exactly §6.4's list. The accessors return node ids, never a
//! parallel struct, so the tree `lower` reads is the tree `print` writes.

mod access;
mod build;

pub(crate) use build::Builder;

use std::collections::BTreeMap;

use super::pattern::Compiled;
use super::tokens::{Token, Trivia};

/// An index into [`Cst`]'s element arena.
pub(crate) type NodeId = u32;

/// An index into [`Cst`]'s token table.
pub(crate) type TokenId = u32;

/// An index into [`Cst`]'s trivia table.
pub(crate) type TriviaId = u32;

/// One production of §6.1, as a node of the tree (§6.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NodeKind {
    /// `file`: the root, holding every top-level section.
    File,
    /// `app`
    App,
    /// `entrypoint`
    Entrypoint,
    /// The `preload` directive of an `entrypoint python` block.
    Preload,
    /// `store`
    Store,
    /// `store_block`
    StoreBlock,
    /// `slot`
    Slot,
    /// `trait`
    Trait,
    /// `view`
    View,
    /// `view_header`: the methods and patterns written on the `view` line.
    ViewHeader,
    /// `endpoint`
    Endpoint,
    /// `endpoint_block`
    EndpointBlock,
    /// `body`
    Body,
    /// `use`
    Use,
    /// `egress`
    Egress,
    /// `prefork`
    Prefork,
    /// `store_grant`
    Grant,
    /// `grant_block`
    GrantBlock,
    /// `table_grant`
    TableGrant,
    /// `static`
    Static,
    /// `static_directive`
    StaticDirective,
    /// `pattern`
    Pattern,
    /// `query`
    Query,
}

/// One element of the arena (§14.1).
///
/// A node names the half-open range of its children; a token or trivia element
/// names its entry in the tree's own table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Element {
    /// A node: its kind and the range of its children in the arena.
    Node {
        /// The production this node is.
        kind: NodeKind,
        /// Index of the node's first child.
        first: u32,
        /// One past the index of the node's last child.
        last: u32,
    },
    /// A token, by index into the tree's token table.
    Token(TokenId),
    /// A trivia run, by index into the tree's trivia table.
    Trivia(TriviaId),
}

/// The one tree: an arena of elements, the source it was built from, and the
/// tokens and trivia the elements name (§14.1).
///
/// The source is owned, so [`Cst::text`] can hand back the exact bytes the
/// tree spans without a lifetime on the type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Cst {
    /// Every element, in source order.
    elements: Vec<Element>,
    /// Every token, in source order.
    tokens: Vec<Token>,
    /// Every trivia run, in source order.
    trivia: Vec<Trivia>,
    /// The `File` node.
    root: NodeId,
    /// The compiled form of every `pattern`, by its token (§8.1).
    ///
    /// A pattern is compiled while it is parsed, so a bad one is refused at its
    /// own `line:col` and `lower` reads the fragment instead of recompiling it.
    patterns: BTreeMap<TokenId, Compiled>,
    /// The source the spans index.
    text: String,
}

/// The source, rebuilt from the tree: every token's leading trivia, then the
/// token, in source order (P1, §14.3).
///
/// This is a byte-for-byte concatenation with no layout logic, so it proves the
/// tree lost nothing: `print_lossless(&parse(text)?) == text` for every
/// parseable text.
#[allow(dead_code)] // the P1 module tests are its only reader (§14.3)
pub(crate) fn print_lossless(cst: &Cst) -> String {
    let mut out = String::with_capacity(cst.text.len());
    let mut stack: Vec<Element> = cst.children(cst.root).collect();
    stack.reverse();
    while let Some(element) = stack.pop() {
        match element {
            Element::Token(id) => out.push_str(cst.token_text(id)),
            Element::Trivia(id) => {
                if let Some(trivia) = cst.trivia.get(id as usize)
                    && let Some(text) = cst.slice(trivia.span.clone())
                {
                    out.push_str(text);
                }
            }
            Element::Node { first, last, .. } => {
                for index in (first..last).rev() {
                    if let Some(child) = cst.elements.get(index as usize) {
                        stack.push(*child);
                    }
                }
            }
        }
    }
    out
}
