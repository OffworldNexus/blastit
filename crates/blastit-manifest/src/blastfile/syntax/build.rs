//! The one-pass builder: how the parser appends elements to the arena in source order.

use std::collections::BTreeMap;

use super::*;
use crate::blastfile::pattern::Compiled;
use crate::blastfile::tokens::{Token, Trivia};

/// Builds one [`Cst`] while the parser walks the token stream.
///
/// The builder keeps the tree as nodes with item lists, then seals it in two
/// passes: one run of children per node, laid out contiguously, so a node's
/// `first..last` is exactly its direct children and a walk from the root visits
/// every element once. Nodes are created in pre-order, so a parent's id is
/// always lower than its children's.
#[derive(Debug, Default)]
pub(crate) struct Builder {
    /// Every node, in creation order; node `0` is the root.
    nodes: Vec<TempNode>,
    /// The nodes currently open, innermost last.
    open: Vec<usize>,
}

/// One node before the arena is laid out.
#[derive(Debug)]
struct TempNode {
    /// The production this node is.
    kind: NodeKind,
    /// The node's children, in source order.
    items: Vec<Item>,
}

/// One child of a node before the arena is laid out.
#[derive(Clone, Copy, Debug)]
pub(super) enum Item {
    /// A token, by index into the tree's token table.
    Token(TokenId),
    /// A trivia run, by index into the tree's trivia table.
    Trivia(TriviaId),
    /// A child node, by its index in [`Builder::nodes`].
    Node(usize),
}

impl Builder {
    /// A builder with an empty tree.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Opens a node; its children follow until [`Builder::finish`].
    pub(crate) fn start(&mut self, kind: NodeKind) {
        self.nodes.push(TempNode {
            kind,
            items: Vec::new(),
        });
        self.open.push(self.nodes.len().saturating_sub(1));
    }

    /// Closes the innermost open node, attaching it to its parent.
    pub(crate) fn finish(&mut self) {
        let Some(id) = self.open.pop() else {
            return;
        };
        if let Some(parent) = self.open.last().copied()
            && let Some(node) = self.nodes.get_mut(parent)
        {
            node.items.push(Item::Node(id));
        }
    }

    /// Appends one token element to the innermost open node.
    pub(crate) fn token(&mut self, token: TokenId) {
        if let Some(node) = self.open.last().and_then(|id| self.nodes.get_mut(*id)) {
            node.items.push(Item::Token(token));
        }
    }

    /// Appends one trivia element to the innermost open node.
    pub(crate) fn trivia(&mut self, trivia: TriviaId) {
        if let Some(node) = self.open.last().and_then(|id| self.nodes.get_mut(*id)) {
            node.items.push(Item::Trivia(trivia));
        }
    }

    /// Seals the tree: one contiguous child run per node, then the tables.
    pub(crate) fn build(
        self,
        tokens: Vec<Token>,
        trivia: Vec<Trivia>,
        patterns: BTreeMap<TokenId, Compiled>,
        text: &str,
    ) -> Cst {
        // Where each node's child run starts. Element 0 is the root itself, so
        // the first run starts at 1.
        let mut runs = Vec::with_capacity(self.nodes.len());
        let mut cursor = 1_usize;
        for node in &self.nodes {
            runs.push(cursor);
            cursor = cursor.saturating_add(node.items.len());
        }
        let mut elements: Vec<Element> = Vec::with_capacity(cursor);
        let root = self.nodes.first();
        let root_run = runs.first().copied().unwrap_or(0);
        elements.push(Element::Node {
            kind: root.map_or(NodeKind::File, |node| node.kind),
            first: root_run as u32,
            last: root_run.saturating_add(root.map_or(0, |node| node.items.len())) as u32,
        });
        for node in &self.nodes {
            for item in &node.items {
                let element = match item {
                    Item::Token(token) => Element::Token(*token),
                    Item::Trivia(trivia) => Element::Trivia(*trivia),
                    Item::Node(child) => {
                        let start = runs.get(*child).copied().unwrap_or(0);
                        let len = self.nodes.get(*child).map_or(0, |node| node.items.len());
                        Element::Node {
                            kind: self
                                .nodes
                                .get(*child)
                                .map_or(NodeKind::File, |node| node.kind),
                            first: start as u32,
                            last: start.saturating_add(len) as u32,
                        }
                    }
                };
                elements.push(element);
            }
        }
        Cst {
            elements,
            tokens,
            trivia,
            root: 0,
            patterns,
            text: text.to_owned(),
        }
    }
}
