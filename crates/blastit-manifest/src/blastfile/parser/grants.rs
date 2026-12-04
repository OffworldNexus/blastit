//! Grant readers: the `postgres` statements, the `table` grant and the `static` and `grant` blocks.

use super::*;
use crate::blastfile::syntax::NodeKind;
use crate::blastfile::tokens::TokenKind;
use crate::error::ManifestError;

impl<'a> Parser<'a> {
    /// One `table_grant`: `Word ('(' Word (',' Word)* ')')?`.
    pub(super) fn table_grant(&mut self) -> Result<(), ManifestError> {
        self.builder.start(NodeKind::TableGrant);
        self.word_token("a table name")?;
        if self.peek() == TokenKind::LParen {
            self.bump()?;
            self.newlines()?;
            self.comma_list("a column name", starts_word, Parser::column)?;
            self.newlines()?;
            self.expect(TokenKind::RParen, "`)`")?;
        }
        self.builder.finish();
        Ok(())
    }

    /// `store_grant → 'postgres' ( 'unrestricted' | store_name? grant_body )`.
    pub(super) fn store_grant(
        &mut self,
        state: Option<&mut ViewState>,
    ) -> Result<(), ManifestError> {
        self.builder.start(NodeKind::Grant);
        let at = self.here();
        self.bump()?;
        let mut done = false;
        let store = match self.peek() {
            TokenKind::LBrace => None,
            TokenKind::Word if self.peek_word() == Some("unrestricted") => {
                self.bump()?;
                done = true;
                None
            }
            TokenKind::Word => Some(self.name("a store name")?.0),
            _ => return Err(self.unexpected("`unrestricted`, a store name or `{`")),
        };
        if !done {
            match self.peek() {
                TokenKind::LBrace => self.grant_block()?,
                TokenKind::Word if self.peek_word() == Some("unrestricted") => {
                    self.bump()?;
                }
                _ => return Err(self.unexpected("`unrestricted` or `{`")),
            }
        }
        if let Some(state) = state
            && !state.granted.insert(store)
        {
            return Err(ManifestError::DuplicateGrant {
                at: self.position_of(at),
            });
        }
        self.builder.finish();
        Ok(())
    }

    /// `grant_block → '{' grant* '}'`.
    pub(super) fn grant_block(&mut self) -> Result<(), ManifestError> {
        self.builder.start(NodeKind::GrantBlock);
        let opened = self.open_block()?;
        loop {
            self.newlines()?;
            if self.peek() == TokenKind::Eof {
                return Err(self.unclosed(opened));
            }
            if self.peek() == TokenKind::RBrace {
                break;
            }
            self.grant()?;
            self.end_statement()?;
        }
        self.close_block(opened)?;
        self.builder.finish();
        Ok(())
    }

    /// One `grant` of a grant block (§6.1).
    pub(super) fn grant(&mut self) -> Result<(), ManifestError> {
        let Some(word) = self.peek_word() else {
            return Err(self.unexpected("a grant"));
        };
        match word {
            "transactions" => {
                self.bump()?;
                Ok(())
            }
            "functions" => {
                self.bump()?;
                self.comma_list("a function name", starts_word, Parser::function)?;
                Ok(())
            }
            "select" | "insert" | "update" => {
                self.bump()?;
                self.comma_list("a table name", starts_word, Parser::table_grant)?;
                Ok(())
            }
            "delete" => {
                self.bump()?;
                self.comma_list("a table name", starts_word, Parser::table_name)?;
                Ok(())
            }
            "query" => {
                self.builder.start(NodeKind::Query);
                self.bump()?;
                self.any_string("a `'…'` or `\"…\"` string")?;
                self.builder.finish();
                Ok(())
            }
            "workers" => Err(ManifestError::WorkersRemoved { at: self.at() }),
            other => Err(ManifestError::NotADirectiveHere {
                at: self.at(),
                word: other.to_owned(),
                block: "a grant block",
                takes: "`transactions`, `functions`, `select`, `insert`, `update`, `delete` and `query`",
            }),
        }
    }

    /// `static → 'static' Str '{' static_directive* '}'`.
    pub(super) fn static_(&mut self) -> Result<(), ManifestError> {
        self.builder.start(NodeKind::Static);
        self.bump()?;
        self.string_token("a `\"…\"` prefix")?;
        let opened = self.open_block()?;
        loop {
            self.newlines()?;
            if self.peek() == TokenKind::Eof {
                return Err(self.unclosed(opened));
            }
            if self.peek() == TokenKind::RBrace {
                break;
            }
            let Some(word) = self.peek_word() else {
                return Err(self.unexpected("a `static` directive"));
            };
            match word {
                "root" | "index" | "fallback" => {
                    self.builder.start(NodeKind::StaticDirective);
                    self.bump()?;
                    self.string_token("a `\"…\"` path")?;
                    self.builder.finish();
                }
                "immutable" => {
                    self.builder.start(NodeKind::StaticDirective);
                    self.bump()?;
                    // Bare `immutable` is a statement on its own (§9.4): the
                    // token that ends it is the separator, not an item.
                    if !matches!(
                        self.peek(),
                        TokenKind::Newline | TokenKind::Semi | TokenKind::RBrace
                    ) {
                        self.pattern_list()?;
                    }
                    self.builder.finish();
                }
                "workers" => return Err(ManifestError::WorkersRemoved { at: self.at() }),
                other => {
                    return Err(ManifestError::NotADirectiveHere {
                        at: self.at(),
                        word: other.to_owned(),
                        block: "a `static` block",
                        takes: "`root`, `index`, `fallback` and `immutable`",
                    });
                }
            }
            self.end_statement()?;
        }
        self.close_block(opened)?;
        self.builder.finish();
        Ok(())
    }
}
