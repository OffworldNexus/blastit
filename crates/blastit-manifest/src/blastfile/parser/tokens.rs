//! Token readers: block braces, strings, names and the `$IDENT` and word tokens a statement consumes.

use super::*;
use crate::blastfile::MAX_BLOCK_DEPTH;
use crate::blastfile::syntax::TokenId;
use crate::blastfile::tokens::TokenKind;
use crate::error::ManifestError;

impl<'a> Parser<'a> {
    /// Consumes a `{`, checks §4.5's depth budget, and returns its offset.
    pub(super) fn open_block(&mut self) -> Result<u32, ManifestError> {
        let opened = self.here();
        self.expect(TokenKind::LBrace, "`{`")?;
        self.depth = self.depth.saturating_add(1);
        if self.depth > MAX_BLOCK_DEPTH {
            return Err(ManifestError::BlockTooDeep {
                at: self.position_of(opened),
            });
        }
        self.last_block = Some(opened);
        Ok(opened)
    }

    /// Consumes the `}` that closes the block opened at `opened`.
    pub(super) fn close_block(&mut self, opened: u32) -> Result<(), ManifestError> {
        if self.peek() == TokenKind::Eof {
            return Err(self.unclosed(opened));
        }
        self.expect(TokenKind::RBrace, "`}`")?;
        self.depth = self.depth.saturating_sub(1);
        Ok(())
    }

    // ---- leaves ---------------------------------------------------------

    /// Consumes a `"…"` string, or refuses with `what`.
    pub(super) fn string_token(&mut self, what: &'static str) -> Result<TokenId, ManifestError> {
        if self.peek() != TokenKind::Str {
            return Err(self.unexpected(what));
        }
        self.bump()
    }

    /// Consumes a `"…"` or `'…'` string, or refuses with `what`.
    pub(super) fn any_string(&mut self, what: &'static str) -> Result<TokenId, ManifestError> {
        if !matches!(self.peek(), TokenKind::Str | TokenKind::RawStr) {
            return Err(self.unexpected(what));
        }
        self.bump()
    }

    /// Consumes a `$IDENT`, refusing a quoted literal with §5.3's sentence.
    pub(super) fn env_token(&mut self) -> Result<TokenId, ManifestError> {
        match self.peek() {
            TokenKind::Env => self.bump(),
            TokenKind::Str | TokenKind::RawStr => Err(ManifestError::QuotedStore { at: self.at() }),
            _ => Err(self.unexpected("`$IDENT`")),
        }
    }

    /// Consumes a `Word`, or refuses with `what`.
    pub(super) fn word_token(&mut self, what: &'static str) -> Result<TokenId, ManifestError> {
        if self.peek() != TokenKind::Word {
            return Err(self.unexpected(what));
        }
        self.bump()
    }

    /// Consumes a name — `[a-z0-9][a-z0-9_-]*` — and returns it with its offset.
    pub(super) fn name(&mut self, what: &'static str) -> Result<(String, u32), ManifestError> {
        let Some(word) = self.peek_word() else {
            return Err(self.unexpected(what));
        };
        if !is_name(word) {
            return Err(ManifestError::InvalidName {
                at: self.at(),
                name: word.to_owned(),
            });
        }
        let at = self.here();
        let name = word.to_owned();
        self.bump()?;
        Ok((name, at))
    }

    /// Consumes a `view` name, refusing a `Method` with §6.7's own sentence.
    pub(super) fn view_name(&mut self) -> Result<(String, u32), ManifestError> {
        let Some(word) = self.peek_word() else {
            return Err(self.unexpected("a view name"));
        };
        if is_method_word(word) {
            return Err(ManifestError::MethodAsName {
                at: self.at(),
                name: word.to_owned(),
            });
        }
        self.name("a view name")
    }

    /// One `Str` item of a list.
    pub(super) fn string_item(&mut self) -> Result<(), ManifestError> {
        self.string_token("a `\"…\"` string").map(|_| ())
    }

    /// One trait name of a `use` list.
    pub(super) fn trait_name(&mut self) -> Result<(), ManifestError> {
        self.name("a trait name").map(|_| ())
    }

    /// One column of a table grant.
    pub(super) fn column(&mut self) -> Result<(), ManifestError> {
        self.word_token("a column name").map(|_| ())
    }

    /// One table name of a `delete` grant.
    pub(super) fn table_name(&mut self) -> Result<(), ManifestError> {
        self.word_token("a table name").map(|_| ())
    }

    /// One `function` of a `functions` grant: `Word ('.' Word)*`.
    pub(super) fn function(&mut self) -> Result<(), ManifestError> {
        self.word_token("a function name")?;
        while self.peek() == TokenKind::Dot {
            self.bump()?;
            self.word_token("a function name")?;
        }
        Ok(())
    }
}
