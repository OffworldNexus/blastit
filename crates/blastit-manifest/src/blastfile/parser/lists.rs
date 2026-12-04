//! List readers: patterns, method lists and comma-separated items, each bounded by `MAX_LIST_ITEMS`.

use super::*;
use crate::blastfile::MAX_LIST_ITEMS;
use crate::blastfile::pattern::{self};
use crate::blastfile::syntax::{NodeKind, TokenId};
use crate::blastfile::tokens::{TokenKind, raw_value, str_value};
use crate::error::ManifestError;

impl<'a> Parser<'a> {
    /// One `pattern`: a `"…"` string, or `regex` and a `'…'` string.
    ///
    /// The pattern is compiled here, at its own position, so §8.3's rows and
    /// the `regex` crate's own message are parse refusals with a `line:col`
    /// (§8.1: both spellings are capped at `MAX_PATTERN_BYTES` "in the parser").
    /// The fragment it emits is stored in the tree, keyed by the pattern's
    /// token, so `lower` reads it instead of compiling the text a second time.
    pub(super) fn pattern(&mut self) -> Result<TokenId, ManifestError> {
        self.builder.start(NodeKind::Pattern);
        let (token, compiled) = match self.peek() {
            TokenKind::Str => {
                let at = self.at();
                let token = self.bump()?;
                let text = str_value(self.token_text(token));
                (token, pattern::compile(&text, at)?)
            }
            TokenKind::Word if self.peek_word() == Some("regex") => {
                self.bump()?;
                match self.peek() {
                    TokenKind::RawStr => {
                        let at = self.at();
                        let token = self.bump()?;
                        let text = raw_value(self.token_text(token));
                        (token, pattern::compile_regex(text, at)?)
                    }
                    TokenKind::Str => {
                        return Err(ManifestError::RegexNeedsRawString { at: self.at() });
                    }
                    _ => return Err(ManifestError::RegexWithoutRawString { at: self.at() }),
                }
            }
            _ => return Err(self.unexpected("a pattern")),
        };
        self.patterns.insert(token, compiled);
        self.builder.finish();
        Ok(token)
    }

    // ---- lists ----------------------------------------------------------

    /// A comma-separated list of at least one item (§6.1, §4.5).
    ///
    /// A `Newline` right after a `,` continues the list (§6.6) and stays in the
    /// tree; a `,` with no item after it is §6.7's trailing-comma refusal, and
    /// the 257th item is §4.5's list cap.
    pub(super) fn comma_list<T>(
        &mut self,
        what: &'static str,
        starts: fn(TokenKind, Option<&str>) -> bool,
        item: fn(&mut Self) -> Result<T, ManifestError>,
    ) -> Result<Vec<T>, ManifestError> {
        if self.peek() == TokenKind::Comma {
            return Err(ManifestError::ListStartsWithComma { at: self.at() });
        }
        if !starts(self.peek(), self.peek_word()) {
            return Err(self.unexpected(what));
        }
        let mut items = vec![item(self)?];
        while self.peek() == TokenKind::Comma {
            let comma = self.here();
            self.bump()?;
            self.newlines()?;
            if !starts(self.peek(), self.peek_word()) {
                if self.peek() == TokenKind::Comma {
                    return Err(self.unexpected(what));
                }
                return Err(ManifestError::TrailingComma {
                    at: self.position_of(comma),
                });
            }
            if items.len() >= MAX_LIST_ITEMS {
                return Err(ManifestError::TooManyListItems { at: self.at() });
            }
            items.push(item(self)?);
        }
        Ok(items)
    }

    /// `methods`: `Method (',' Method)*`.
    pub(super) fn method_list(&mut self) -> Result<Vec<(String, u32)>, ManifestError> {
        self.comma_list("a method", starts_method, Parser::method_token)
    }

    /// One `Method` of a method list.
    fn method_token(&mut self) -> Result<(String, u32), ManifestError> {
        let Some(word) = self.peek_word() else {
            return Err(self.unexpected("a method"));
        };
        if !is_method_word(word) {
            return Err(self.not_a_method());
        }
        let at = self.here();
        let method = word.to_owned();
        self.bump()?;
        Ok((method, at))
    }

    /// `patterns`: `pattern (',' pattern)*`.
    pub(super) fn pattern_list(&mut self) -> Result<Vec<TokenId>, ManifestError> {
        self.comma_list("a pattern", starts_pattern, Parser::pattern)
    }

    // ---- statements -----------------------------------------------------
}
