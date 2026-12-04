//! The LL(1) `Blastfile` parser (§6): one pass, one token of lookahead, and
//! the one tree of §14.1 as its product.
//!
//! The parser never decides anything with two tokens. §6.2's FIRST sets are
//! disjoint, so every choice is `peek()`: the six top-level sections, the three
//! store forms, the three `view` forms (§6.3), and "endpoint or directive"
//! inside a view block — which is the one-bit rule that a `Word` starting
//! `A`–`Z` is a `Method` and everything else is a keyword (§4.2).
//!
//! Every loop is bounded by the input and every nesting by the grammar: the
//! depth counter refuses a third block (§4.5's `MAX_BLOCK_DEPTH`) before the
//! recursion can grow, and every list loop refuses its 257th item
//! (`MAX_LIST_ITEMS`). The cursor is a slice iterator, not a hand-written
//! index, so no scan can be frozen by a mutant (`LESSONS.md`).
//!
//! Nothing here lowers into a `Manifest`: `lower` does that. The one value
//! the parser does decide is a pattern's text, because §8.3's rows are refusals
//! at the pattern's own `line:col` (§8.1) and only the parser sees which
//! spelling was written. The compiled fragment is stored on the pattern's
//! token, so `lower` reads it instead of compiling the text a second time.

mod errors;
mod grants;
mod lists;
mod sections;
mod tokens;
mod views;
mod words;
use words::*;

use std::collections::{BTreeMap, HashMap, HashSet};

use super::MAX_SOURCE_BYTES;
use super::lexer::lex;
use super::pattern::Compiled;
use super::syntax::{Builder, Cst, TokenId};
use super::tokens::{Lexed, Token, TokenKind};
use crate::error::{ManifestError, ManifestErrors, Position};

/// Parses one `Blastfile` into the lossless tree of §14.1.
///
/// The size cap is checked before a byte is lexed (§4.5), so a hostile input is
/// refused by one `len()` rather than by a token stream that has to be built
/// first.
///
/// # Errors
///
/// [`ManifestError::TooLarge`] over 16 MiB, the lexer's own refusals (§5.3), and
/// §6.7's parse refusals — each at the offending token's `line:col`.
pub(crate) fn parse(text: &str) -> Result<Cst, ManifestErrors> {
    if text.len() > MAX_SOURCE_BYTES {
        return Err(ManifestError::TooLarge {
            bytes: text.len() as u64,
        }
        .into());
    }
    let lexed = lex(text).map_err(ManifestErrors::from)?;
    let mut parser = Parser::new(text, &lexed);
    parser.file().map_err(ManifestErrors::from)?;
    Ok(parser.into_cst(&lexed))
}

/// The byte offset of the start of every line, `0` first (§18's `line:col`).
///
/// One pass over the source, so a position is a binary search: the pattern hook
/// asks for one per pattern, and a per-item scan from byte 0 is `O(n²)` on a
/// generated file (`LESSONS.md`). `lower` builds the same index
/// once, so a lowering refusal is a `line:col` too.
pub(crate) fn line_starts(text: &str) -> Vec<u32> {
    let mut starts = Vec::new();
    starts.push(0);
    starts.extend(
        text.bytes()
            .enumerate()
            .filter(|(_, byte)| *byte == b'\n')
            .map(|(offset, _)| offset as u32 + 1),
    );
    starts
}

/// What one `view` block has declared so far, for §6.7's duplicate rows.
#[derive(Debug, Default)]
struct ViewState {
    /// How many endpoints the view declares, the header's included.
    endpoints: u32,
    /// Whether the view body already declares a `body`.
    body: bool,
    /// The stores the view body already grants; `None` is the default store.
    granted: HashSet<Option<String>>,
}

/// One parse: the source, the token stream, and the tree being built.
struct Parser<'a> {
    /// The source, for token text and `line:col`.
    text: &'a str,
    /// The byte offset of the start of every line, so a position is a binary
    /// search instead of a scan from byte 0 (`LESSONS.md`).
    line_starts: Vec<u32>,
    /// Every token, so a token's index is its `TokenId`.
    tokens: &'a [Token],
    /// The tokens not yet consumed; `Eof` is the last one.
    rest: std::slice::Iter<'a, Token>,
    /// The arena being built.
    builder: Builder,
    /// The compiled form of every `pattern`, by its token (§8.1).
    patterns: BTreeMap<TokenId, Compiled>,
    /// How many blocks are open, for §4.5's `MAX_BLOCK_DEPTH`.
    depth: u32,
    /// Offset of the most recently opened block, for the stray-`}` sentence.
    last_block: Option<u32>,
    /// Offset of the first `app`, for the duplicate sentence.
    app: Option<u32>,
    /// Offset of the first `entrypoint`, for the duplicate sentence.
    entrypoint: Option<u32>,
    /// Every `view` name and the offset of its first declaration.
    views: HashMap<String, u32>,
    /// Every `trait` name and the offset of its first declaration.
    traits: HashMap<String, u32>,
    /// Every named `postgres` store and the offset of its first declaration.
    stores: HashMap<String, u32>,
}

impl<'a> Parser<'a> {
    /// A parser at the first token of `lexed`.
    fn new(text: &'a str, lexed: &'a Lexed) -> Self {
        Self {
            text,
            line_starts: line_starts(text),
            tokens: &lexed.tokens,
            rest: lexed.tokens.iter(),
            builder: Builder::new(),
            patterns: BTreeMap::new(),
            depth: 0,
            last_block: None,
            app: None,
            entrypoint: None,
            views: HashMap::new(),
            traits: HashMap::new(),
            stores: HashMap::new(),
        }
    }

    /// Seals the tree, copying the token and trivia tables into it (§5.2).
    fn into_cst(self, lexed: &Lexed) -> Cst {
        self.builder.build(
            lexed.tokens.clone(),
            lexed.trivia.clone(),
            self.patterns,
            self.text,
        )
    }

    // ---- the cursor -----------------------------------------------------

    /// What the next token is; `Eof` past the end.
    fn peek(&self) -> TokenKind {
        self.rest
            .as_slice()
            .first()
            .map_or(TokenKind::Eof, |token| token.kind)
    }

    /// The next token's `Word` text, when it is a `Word`.
    fn peek_word(&self) -> Option<&'a str> {
        let token = self.rest.as_slice().first()?;
        if token.kind != TokenKind::Word {
            return None;
        }
        self.text
            .get(token.span.start as usize..token.span.end as usize)
    }

    /// The next token's source text, whatever kind it is.
    fn here_text(&self) -> Option<&'a str> {
        let token = self.rest.as_slice().first()?;
        self.text
            .get(token.span.start as usize..token.span.end as usize)
    }

    /// The byte offset of the next token; the end of the source past `Eof`.
    fn here(&self) -> u32 {
        self.rest
            .as_slice()
            .first()
            .map_or(self.text.len() as u32, |token| token.span.start)
    }

    /// The next token's position, 1-based, `col` in `char`s (§18).
    fn at(&self) -> Position {
        self.position_of(self.here())
    }

    /// The position of a byte offset, 1-based, `col` in `char`s.
    ///
    /// The line is a binary search over [`line_starts`], so this is `O(log n)`
    /// rather than a scan from byte 0: the pattern hook calls it once per
    /// pattern, and a scan per item is `O(n²)` on a generated file
    /// (`LESSONS.md`).
    fn position_of(&self, offset: u32) -> Position {
        let end = (offset as usize).min(self.text.len());
        // The number of line starts at or before `end` is the 1-based line.
        let line = self
            .line_starts
            .partition_point(|start| *start as usize <= end)
            .max(1);
        let start = self
            .line_starts
            .get(line.saturating_sub(1))
            .copied()
            .unwrap_or(0);
        let col = self
            .text
            .get(start as usize..end)
            .map_or(1, |tail| tail.chars().count() as u32 + 1);
        Position::at(line as u32, col)
    }

    /// The line of a byte offset.
    fn line_of(&self, offset: u32) -> u32 {
        self.position_of(offset).line()
    }

    /// The source text a token spans.
    fn token_text(&self, token: TokenId) -> &'a str {
        self.tokens
            .get(token as usize)
            .and_then(|token| {
                self.text
                    .get(token.span.start as usize..token.span.end as usize)
            })
            .unwrap_or("")
    }

    /// Consumes the next token, emitting its leading trivia and the token.
    ///
    /// The index comes from the iterator's own length, so the step is the
    /// iterator and nothing can freeze it.
    fn bump(&mut self) -> Result<TokenId, ManifestError> {
        let index = self.tokens.len().saturating_sub(self.rest.len()) as u32;
        let Some(token) = self.rest.next() else {
            return Err(self.unexpected("a token"));
        };
        let leading = token.leading.clone();
        for trivia in leading {
            self.builder.trivia(trivia);
        }
        self.builder.token(index);
        Ok(index)
    }

    /// Consumes the next token when it is `kind`, or refuses with `what`.
    fn expect(&mut self, kind: TokenKind, what: &'static str) -> Result<TokenId, ManifestError> {
        if self.peek() != kind {
            return Err(self.unexpected(what));
        }
        self.bump()
    }

    /// Consumes every `Newline` and `;` token, leaving them in the tree (§6.6).
    ///
    /// Returns whether it consumed one, which is how a statement knows it was
    /// terminated.
    fn separators(&mut self) -> Result<bool, ManifestError> {
        let skipped = self
            .rest
            .as_slice()
            .iter()
            .take_while(|token| matches!(token.kind, TokenKind::Newline | TokenKind::Semi))
            .count();
        for _ in 0..skipped {
            self.bump()?;
        }
        Ok(skipped > 0)
    }

    /// Consumes every `Newline`, leaving them in the tree (§6.6).
    ///
    /// A `Newline` right after a `,`, a `{` or an unclosed `(` continues the
    /// statement rather than ending it, so those three places skip newlines
    /// only — a `;` there still ends the statement.
    fn newlines(&mut self) -> Result<(), ManifestError> {
        let skipped = self
            .rest
            .as_slice()
            .iter()
            .take_while(|token| token.kind == TokenKind::Newline)
            .count();
        for _ in 0..skipped {
            self.bump()?;
        }
        Ok(())
    }

    /// Ends one statement: a `Newline`, a `;`, the closing `}` or the end of
    /// the file must follow (§6.6).
    fn end_statement(&mut self) -> Result<(), ManifestError> {
        if !self.separators()? && !matches!(self.peek(), TokenKind::Eof | TokenKind::RBrace) {
            return Err(self.unexpected("a newline, `;` or `}`"));
        }
        Ok(())
    }

    // ---- refusals -------------------------------------------------------
}
