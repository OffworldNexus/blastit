//! Refusal construction: the `expected …, found …` sentences a parse failure carries (§18).

use super::*;
use crate::blastfile::tokens::TokenKind;
use crate::error::{ManifestError, clipped};

impl<'a> Parser<'a> {
    /// What the next token is, for an `expected …, found …` refusal.
    ///
    /// A `Word` or an `$IDENT` is a name and is quoted as written; a string is
    /// named by its class, never echoed, so no value that could be a credential
    /// reaches a message (§18).
    pub(super) fn describe(&self, kind: TokenKind) -> String {
        match kind {
            TokenKind::Word | TokenKind::Env => match self.here_text() {
                Some(text) => format!("`{}`", clipped(text)),
                None => "a word".to_owned(),
            },
            TokenKind::Str => "a string".to_owned(),
            TokenKind::RawStr => "a raw string".to_owned(),
            TokenKind::LBrace => "`{`".to_owned(),
            TokenKind::RBrace => "`}`".to_owned(),
            TokenKind::LParen => "`(`".to_owned(),
            TokenKind::RParen => "`)`".to_owned(),
            TokenKind::Comma => "`,`".to_owned(),
            TokenKind::Semi => "`;`".to_owned(),
            TokenKind::Newline => "a newline".to_owned(),
            TokenKind::Equals => "`=`".to_owned(),
            TokenKind::Dot => "`.`".to_owned(),
            TokenKind::Unknown(byte) => format!("byte 0x{byte:x}"),
            TokenKind::Eof => "the end of the file".to_owned(),
        }
    }

    /// The refusal for "the grammar does not allow this token here".
    ///
    /// Three tokens have their own sentence wherever they appear — an unknown
    /// byte (§5.1), a `.` outside a `functions` name (§6.7) and an `=` (§5.3) —
    /// so every call site gets the specific one for free.
    pub(super) fn unexpected(&self, expected: &'static str) -> ManifestError {
        let at = self.at();
        match self.peek() {
            TokenKind::Unknown(byte) => ManifestError::UnknownByte { at, byte },
            TokenKind::Dot => ManifestError::DotOutsideFunction { at },
            TokenKind::Equals => ManifestError::Equals { at },
            kind => ManifestError::Unexpected {
                at,
                expected,
                found: self.describe(kind),
            },
        }
    }

    /// The refusal for a block that reaches the end of the file unclosed.
    pub(super) fn unclosed(&self, opened: u32) -> ManifestError {
        ManifestError::UnclosedBlock {
            at: self.at(),
            opened: self.line_of(opened),
        }
    }

    /// The refusal for a `}` with no open block.
    pub(super) fn stray_brace(&self) -> ManifestError {
        match self.last_block {
            Some(opened) => ManifestError::StrayCloseBrace {
                at: self.at(),
                opened: self.line_of(opened),
            },
            // A file whose first token is `}` has no block to name, so the
            // generic sentence is the honest one.
            None => self.unexpected("a section"),
        }
    }

    /// The refusal for a lower-case word where a method belongs (§6.7).
    pub(super) fn not_a_method(&self) -> ManifestError {
        match self.peek_word() {
            Some(word) => ManifestError::NotAMethod {
                at: self.at(),
                word: word.to_owned(),
                upper: word.to_ascii_uppercase(),
            },
            None => self.unexpected("a method"),
        }
    }

    /// The refusal for a word inside a `trait` that is not a `postgres` grant.
    pub(super) fn trait_directive(&self, word: &str) -> ManifestError {
        let (what, place) = match word {
            "egress" => ("`egress any`".to_owned(), "on a view"),
            "body" | "use" | "prefork" => (format!("`{}`", clipped(word)), "on a view"),
            "view" | "app" | "entrypoint" | "trait" | "static" => {
                (format!("`{}`", clipped(word)), "at the top level")
            }
            other => {
                return ManifestError::NotADirectiveHere {
                    at: self.at(),
                    word: other.to_owned(),
                    block: "a trait",
                    takes: "`postgres`",
                };
            }
        };
        ManifestError::TraitHoldsGrantsOnly {
            at: self.at(),
            what,
            place,
        }
    }

    // ---- blocks ---------------------------------------------------------
}
