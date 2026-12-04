//! Typed reads over the tree: the accessors `lower`, `sites` and `print` walk `Cst` through.

use std::ops::Range;

use super::*;
use crate::blastfile::pattern::Compiled;
use crate::blastfile::tokens::{TokenKind, TriviaKind};

impl Cst {
    /// The source the tree was built from, byte for byte.
    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    /// The `File` node.
    pub(crate) fn root(&self) -> NodeId {
        self.root
    }

    /// What a node is, or `None` when `node` names no node.
    pub(crate) fn kind(&self, node: NodeId) -> Option<NodeKind> {
        match self.elements.get(node as usize) {
            Some(Element::Node { kind, .. }) => Some(*kind),
            _ => None,
        }
    }

    /// The elements of `node`, in source order.
    pub(crate) fn children(&self, node: NodeId) -> impl Iterator<Item = Element> + '_ {
        self.elements
            .get(self.child_range(node))
            .unwrap_or(&[])
            .iter()
            .copied()
    }

    /// The child nodes of `node`, in source order.
    #[allow(dead_code)] // the editor walks it
    pub(crate) fn child_nodes(&self, node: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let range = self.child_range(node);
        let start = range.start;
        self.elements
            .get(range)
            .unwrap_or(&[])
            .iter()
            .enumerate()
            .filter(|(_, element)| matches!(element, Element::Node { .. }))
            .map(move |(offset, _)| (start + offset) as u32)
    }

    /// The child nodes of `node` that are `kind`, in source order.
    pub(crate) fn of_kind(
        &self,
        node: NodeId,
        kind: NodeKind,
    ) -> impl Iterator<Item = NodeId> + '_ {
        let range = self.child_range(node);
        let start = range.start;
        self.elements
            .get(range)
            .unwrap_or(&[])
            .iter()
            .enumerate()
            .filter_map(move |(offset, element)| match element {
                Element::Node { kind: found, .. } if *found == kind => {
                    Some((start + offset) as u32)
                }
                _ => None,
            })
    }

    /// The first child node of `node` that is `kind`.
    pub(crate) fn first_of_kind(&self, node: NodeId, kind: NodeKind) -> Option<NodeId> {
        self.of_kind(node, kind).next()
    }

    /// The elements of `node` with their arena index, in source order.
    ///
    /// The index of an [`Element::Node`] is that node's id, so a walk that has
    /// to keep tokens and child nodes in one order — `lower`'s grant block, whose
    /// clause keyword and its items are siblings — can use it.
    pub(crate) fn child_elements(
        &self,
        node: NodeId,
    ) -> impl Iterator<Item = (NodeId, Element)> + '_ {
        let range = self.child_range(node);
        let start = range.start as u32;
        self.elements
            .get(range)
            .unwrap_or(&[])
            .iter()
            .enumerate()
            .map(move |(offset, element)| (start + offset as u32, *element))
    }

    /// The `app` section, when the file declares one.
    pub(crate) fn app(&self) -> Option<NodeId> {
        self.first_of_kind(self.root, NodeKind::App)
    }

    /// The `entrypoint` section, when the file declares one.
    pub(crate) fn entrypoint(&self) -> Option<NodeId> {
        self.first_of_kind(self.root, NodeKind::Entrypoint)
    }

    /// Every top-level `postgres` store, in source order.
    pub(crate) fn stores(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.of_kind(self.root, NodeKind::Store)
    }

    /// Every top-level `trait`, in source order.
    pub(crate) fn traits(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.of_kind(self.root, NodeKind::Trait)
    }

    /// Every top-level `view`, in source order.
    pub(crate) fn views(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.of_kind(self.root, NodeKind::View)
    }

    /// Every top-level `static` mount, in source order.
    pub(crate) fn statics(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.of_kind(self.root, NodeKind::Static)
    }

    /// The `slot` nodes of a store, in source order: none for the one-line
    /// `postgres $IDENT` form.
    pub(crate) fn store_slots(&self, store: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        self.first_of_kind(store, NodeKind::StoreBlock)
            .into_iter()
            .flat_map(move |block| self.of_kind(block, NodeKind::Slot))
    }

    /// The `endpoint` nodes of a view, in source order: none for the header
    /// form, whose endpoints are the header's patterns.
    pub(crate) fn endpoints(&self, view: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        self.of_kind(view, NodeKind::Endpoint)
    }

    /// The `pattern` nodes directly under `node`, in source order.
    pub(crate) fn patterns(&self, node: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        self.of_kind(node, NodeKind::Pattern)
    }

    /// The `store_grant` nodes directly under `node`, in source order.
    pub(crate) fn grants(&self, node: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        self.of_kind(node, NodeKind::Grant)
    }

    /// The child tokens of `node`, in source order.
    pub(crate) fn child_tokens(&self, node: NodeId) -> impl Iterator<Item = TokenId> + '_ {
        self.children(node).filter_map(|element| match element {
            Element::Token(id) => Some(id),
            _ => None,
        })
    }

    /// The `Word` tokens directly under `node`, as written.
    pub(crate) fn words(&self, node: NodeId) -> impl Iterator<Item = &str> + '_ {
        self.child_tokens(node)
            .filter(|token| matches!(self.token_kind(*token), Some(TokenKind::Word)))
            .map(|token| self.token_text(token))
    }

    /// The `Str` and `RawStr` tokens directly under `node`, quotes included.
    pub(crate) fn strings(&self, node: NodeId) -> impl Iterator<Item = &str> + '_ {
        self.child_tokens(node)
            .filter(|token| {
                matches!(
                    self.token_kind(*token),
                    Some(TokenKind::Str | TokenKind::RawStr)
                )
            })
            .map(|token| self.token_text(token))
    }

    /// The `Env` tokens directly under `node`, without their `$`.
    pub(crate) fn envs(&self, node: NodeId) -> impl Iterator<Item = &str> + '_ {
        self.child_tokens(node)
            .filter(|token| matches!(self.token_kind(*token), Some(TokenKind::Env)))
            .map(|token| self.token_text(token).trim_start_matches('$'))
    }

    /// What a token is, or `None` when `token` names no token.
    pub(crate) fn token_kind(&self, token: TokenId) -> Option<TokenKind> {
        self.tokens.get(token as usize).map(|token| token.kind)
    }

    /// What a trivia run is, or `None` when `trivia` names no run.
    pub(crate) fn trivia_kind(&self, trivia: TriviaId) -> Option<TriviaKind> {
        self.trivia.get(trivia as usize).map(|trivia| trivia.kind)
    }

    /// The source text a trivia run spans: the spaces, or the `#` and the rest
    /// of the comment line.
    pub(crate) fn trivia_text(&self, trivia: TriviaId) -> &str {
        self.trivia
            .get(trivia as usize)
            .and_then(|trivia| self.slice(trivia.span.clone()))
            .unwrap_or("")
    }

    /// The byte range a trivia run spans.
    pub(crate) fn trivia_span(&self, trivia: TriviaId) -> Option<Range<u32>> {
        self.trivia
            .get(trivia as usize)
            .map(|trivia| trivia.span.clone())
    }

    /// The compiled form of the `pattern` node `node` (§8.1).
    ///
    /// `None` when `node` is not a pattern node. The fragment is what a
    /// `Route.path` entry holds; the text is the value it was compiled from,
    /// decoded for `"…"` (§5.1), so a reader never re-decodes or recompiles.
    pub(crate) fn pattern(&self, node: NodeId) -> Option<&Compiled> {
        let token = self.child_tokens(node).find(|token| {
            matches!(
                self.token_kind(*token),
                Some(TokenKind::Str | TokenKind::RawStr)
            )
        })?;
        self.patterns.get(&token)
    }

    /// The source text a token spans.
    pub(crate) fn token_text(&self, token: TokenId) -> &str {
        self.tokens
            .get(token as usize)
            .and_then(|token| self.slice(token.span.clone()))
            .unwrap_or("")
    }

    /// The source text a token spans, as a byte range.
    pub(crate) fn token_span(&self, token: TokenId) -> Option<Range<u32>> {
        self.tokens
            .get(token as usize)
            .map(|token| token.span.clone())
    }

    /// The first token of `node`'s subtree.
    pub(crate) fn first_token(&self, node: NodeId) -> Option<TokenId> {
        let mut current = node as usize;
        loop {
            let mut next = None;
            for index in self.child_range(current as u32) {
                match self.elements.get(index)? {
                    Element::Token(id) => return Some(*id),
                    Element::Trivia(_) => {}
                    Element::Node { .. } => {
                        next = Some(index);
                        break;
                    }
                }
            }
            current = next?;
        }
    }

    /// The last token of `node`'s subtree.
    pub(crate) fn last_token(&self, node: NodeId) -> Option<TokenId> {
        let mut current = node as usize;
        loop {
            let mut next = None;
            for index in self.child_range(current as u32).rev() {
                match self.elements.get(index)? {
                    Element::Token(id) => return Some(*id),
                    Element::Trivia(_) => {}
                    Element::Node { .. } => {
                        next = Some(index);
                        break;
                    }
                }
            }
            current = next?;
        }
    }

    /// The source text `node`'s subtree spans.
    #[allow(dead_code)] // the editor rewrites a node in place
    pub(crate) fn node_text(&self, node: NodeId) -> &str {
        let start = self.first_token(node).and_then(|id| self.token_span(id));
        let end = self.last_token(node).and_then(|id| self.token_span(id));
        match (start, end) {
            (Some(start), Some(end)) => self.slice(start.start..end.end).unwrap_or(""),
            _ => "",
        }
    }

    /// The half-open range of `node`'s children, or an empty range.
    fn child_range(&self, node: NodeId) -> Range<usize> {
        match self.elements.get(node as usize) {
            Some(Element::Node { first, last, .. }) => *first as usize..*last as usize,
            _ => 0..0,
        }
    }

    /// The source text of a byte range, or `None` when it is not on a char
    /// boundary.
    pub(super) fn slice(&self, span: Range<u32>) -> Option<&str> {
        self.text.get(span.start as usize..span.end as usize)
    }
}
