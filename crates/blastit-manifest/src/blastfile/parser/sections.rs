//! Top-level sections: the file, `app`, `entrypoint`, the store forms and `trait`.

use super::*;
use crate::blastfile::syntax::NodeKind;
use crate::blastfile::tokens::TokenKind;
use crate::error::ManifestError;

/// What may end the line after `entrypoint vite`'s paths: the refusal names the
/// whole shape, because a third path, a block or a word all break the same rule.
const VITE_LINE_END: &str = "the end of the `entrypoint vite` line, which takes a config path and a target path at most, and no block";

impl<'a> Parser<'a> {
    /// `file → statement* EOF`.
    pub(super) fn file(&mut self) -> Result<(), ManifestError> {
        self.builder.start(NodeKind::File);
        loop {
            self.separators()?;
            match self.peek() {
                TokenKind::Eof => break,
                TokenKind::RBrace => return Err(self.stray_brace()),
                _ => {}
            }
            self.statement()?;
            self.end_statement()?;
        }
        self.bump()?;
        self.builder.finish();
        Ok(())
    }

    /// `statement → app | entrypoint | store | trait | view | static`.
    pub(super) fn statement(&mut self) -> Result<(), ManifestError> {
        let Some(word) = self.peek_word() else {
            return Err(self.unexpected("a section"));
        };
        match word {
            "app" => self.app(),
            "entrypoint" => self.entrypoint(),
            "postgres" => self.store(),
            "trait" => self.trait_(),
            "view" => self.view(),
            "static" => self.static_(),
            "workers" => Err(ManifestError::WorkersRemoved { at: self.at() }),
            // §6.7 row 3: a directive of a block written at the top level is
            // "not a directive here", naming the sections the file does take.
            other if is_block_directive(other) => Err(ManifestError::NotADirectiveHere {
                at: self.at(),
                word: other.to_owned(),
                block: "the top level",
                takes: "`app`, `entrypoint`, `postgres`, `trait`, `view` and `static`",
            }),
            other => Err(ManifestError::UnknownKeyword {
                at: self.at(),
                word: other.to_owned(),
            }),
        }
    }

    /// `app → 'app' Str`.
    pub(super) fn app(&mut self) -> Result<(), ManifestError> {
        if let Some(first) = self.app {
            return Err(ManifestError::DuplicateApp {
                at: self.at(),
                first: self.line_of(first),
            });
        }
        self.app = Some(self.here());
        self.builder.start(NodeKind::App);
        self.bump()?;
        self.string_token("a `\"…\"` string")?;
        self.builder.finish();
        Ok(())
    }

    /// `entrypoint → 'entrypoint' ( python | php | node | vite )`.
    pub(super) fn entrypoint(&mut self) -> Result<(), ManifestError> {
        if let Some(first) = self.entrypoint {
            return Err(ManifestError::DuplicateEntrypoint {
                at: self.at(),
                first: self.line_of(first),
            });
        }
        self.entrypoint = Some(self.here());
        self.builder.start(NodeKind::Entrypoint);
        self.bump()?;
        match self.peek_word() {
            Some("python") => {
                self.bump()?;
                self.string_token("a `\"…\"` callable")?;
                if self.peek() == TokenKind::LBrace {
                    self.python_block()?;
                }
            }
            Some("php") => {
                self.bump()?;
                self.string_token("a `\"…\"` path")?;
            }
            Some("node") => {
                self.bump()?;
                self.string_token("a `\"…\"` file")?;
            }
            Some("vite") => {
                self.bump()?;
                self.vite_paths()?;
            }
            Some("workers") => return Err(ManifestError::WorkersRemoved { at: self.at() }),
            Some(_) | None => return Err(self.unexpected("`python`, `php`, `node` or `vite`")),
        }
        self.builder.finish();
        Ok(())
    }

    /// `vite_paths → ( Str ( Str )? )?`: the config file, then the production
    /// target, both optional and in that order. Nothing else may end the line:
    /// a third path, a block or a word is refused where it stands.
    fn vite_paths(&mut self) -> Result<(), ManifestError> {
        let mut paths = 0;
        if self.peek() == TokenKind::Str {
            self.bump()?;
            paths += 1;
            if self.peek() == TokenKind::Str {
                self.bump()?;
                paths += 1;
            }
        }
        match self.peek() {
            TokenKind::Newline | TokenKind::Semi | TokenKind::RBrace | TokenKind::Eof => Ok(()),
            // A `'…'` where a path belongs is the spelling, not a third path: say so.
            TokenKind::RawStr if paths < 2 => {
                Err(self.unexpected("a \"…\" path, in double quotes"))
            }
            _ => Err(self.unexpected(VITE_LINE_END)),
        }
    }

    /// `python_block → '{' 'preload' Str (',' Str)* '}'`.
    fn python_block(&mut self) -> Result<(), ManifestError> {
        let opened = self.open_block()?;
        loop {
            self.newlines()?;
            if self.peek() == TokenKind::Eof {
                return Err(self.unclosed(opened));
            }
            if self.peek() == TokenKind::RBrace {
                break;
            }
            match self.peek_word() {
                Some("preload") => {
                    self.builder.start(NodeKind::Preload);
                    self.bump()?;
                    self.comma_list("a `\"…\"` module", starts_string, Parser::string_item)?;
                    self.builder.finish();
                }
                Some("workers") => return Err(ManifestError::WorkersRemoved { at: self.at() }),
                Some(_) | None => {
                    return Err(ManifestError::EntrypointBlockHoldsPreload { at: self.at() });
                }
            }
            self.end_statement()?;
        }
        self.close_block(opened)
    }

    /// `store → 'postgres' ( Env | store_block | store_name ( Env | store_block ) )`.
    pub(super) fn store(&mut self) -> Result<(), ManifestError> {
        self.builder.start(NodeKind::Store);
        let keyword = self.here();
        self.bump()?;
        match self.peek() {
            TokenKind::Env => {
                self.bump()?;
            }
            TokenKind::LBrace => self.store_block()?,
            TokenKind::Word => {
                if self.peek_word() == Some("unrestricted") {
                    return Err(ManifestError::StoreNameReserved { at: self.at() });
                }
                let (name, at) = self.name("a store name")?;
                if let Some(first) = self.stores.get(&name).copied() {
                    return Err(ManifestError::DuplicateName {
                        at: self.position_of(keyword),
                        kind: "store",
                        name,
                        first: self.line_of(first),
                    });
                }
                self.stores.insert(name, at);
                match self.peek() {
                    TokenKind::Env => {
                        self.bump()?;
                    }
                    TokenKind::LBrace => self.store_block()?,
                    _ => return Err(self.unexpected("`$IDENT` or `{`")),
                }
            }
            TokenKind::Str | TokenKind::RawStr => {
                return Err(ManifestError::QuotedStore { at: self.at() });
            }
            _ => return Err(self.unexpected("`$IDENT`, a store name or `{`")),
        }
        // §6.7: a URL and a block are two forms, so a second one is refused
        // rather than read as the next statement.
        if matches!(self.peek(), TokenKind::Env | TokenKind::LBrace) {
            return Err(ManifestError::StoreTwoForms { at: self.at() });
        }
        self.builder.finish();
        Ok(())
    }

    /// `store_block → '{' slot* '}'`.
    pub(super) fn store_block(&mut self) -> Result<(), ManifestError> {
        self.builder.start(NodeKind::StoreBlock);
        let opened = self.open_block()?;
        let mut slots: Vec<&'static str> = Vec::new();
        loop {
            self.newlines()?;
            if self.peek() == TokenKind::Eof {
                return Err(self.unclosed(opened));
            }
            if self.peek() == TokenKind::RBrace {
                break;
            }
            let Some(word) = self.peek_word() else {
                return Err(self.unexpected("a store slot"));
            };
            let slot: &'static str = match word {
                "host" => "host",
                "port" => "port",
                "user" => "user",
                "password" => "password",
                "database" => "database",
                "sslmode" => "sslmode",
                "ca_cert" => "ca_cert",
                "url" => return Err(ManifestError::UrlSlot { at: self.at() }),
                "workers" => return Err(ManifestError::WorkersRemoved { at: self.at() }),
                other => {
                    return Err(ManifestError::NotADirectiveHere {
                        at: self.at(),
                        word: other.to_owned(),
                        block: "a store block",
                        takes: "`host`, `port`, `user`, `password`, `database`, `sslmode` and `ca_cert`",
                    });
                }
            };

            if slots.contains(&slot) {
                return Err(ManifestError::DuplicateSlot {
                    at: self.at(),
                    slot,
                });
            }
            slots.push(slot);
            self.builder.start(NodeKind::Slot);
            self.bump()?;
            self.env_token()?;
            self.builder.finish();
            self.end_statement()?;
        }
        if slots.is_empty() {
            return Err(ManifestError::EmptyStoreBlock {
                at: self.position_of(opened),
            });
        }
        self.close_block(opened)?;
        self.builder.finish();
        Ok(())
    }

    /// `trait → 'trait' Word '{' store_grant* '}'`.
    fn trait_(&mut self) -> Result<(), ManifestError> {
        self.builder.start(NodeKind::Trait);
        let keyword = self.here();
        self.bump()?;
        let (name, at) = self.name("a trait name")?;
        if let Some(first) = self.traits.get(&name).copied() {
            return Err(ManifestError::DuplicateName {
                at: self.position_of(keyword),
                kind: "trait",
                name,
                first: self.line_of(first),
            });
        }
        self.traits.insert(name, at);
        let opened = self.open_block()?;
        loop {
            self.newlines()?;
            if self.peek() == TokenKind::Eof {
                return Err(self.unclosed(opened));
            }
            if self.peek() == TokenKind::RBrace {
                break;
            }
            match self.peek_word() {
                // A trait's grants are not deduplicated: §6.7 refuses two
                // `postgres` blocks for one store *in a view*, and a trait's
                // grants are unioned by `lower`.
                Some("postgres") => self.store_grant(None)?,
                Some("workers") => return Err(ManifestError::WorkersRemoved { at: self.at() }),
                Some(other) => return Err(self.trait_directive(other)),
                None => return Err(self.unexpected("`postgres`")),
            }
            self.end_statement()?;
        }
        self.close_block(opened)?;
        self.builder.finish();
        Ok(())
    }
}
