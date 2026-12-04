//! `view` blocks and their directives: endpoints, `body`, `use`, `egress` and `prefork`.

use super::*;
use crate::blastfile::syntax::NodeKind;
use crate::blastfile::tokens::TokenKind;
use crate::error::ManifestError;

impl<'a> Parser<'a> {
    /// `view → 'view' Word ( view_header view_block | view_block )`.
    pub(super) fn view(&mut self) -> Result<(), ManifestError> {
        self.builder.start(NodeKind::View);
        let keyword = self.here();
        self.bump()?;
        let (name, at) = self.view_name()?;
        if let Some(first) = self.views.get(&name).copied() {
            return Err(ManifestError::DuplicateName {
                at: self.position_of(keyword),
                kind: "view",
                name,
                first: self.line_of(first),
            });
        }
        self.views.insert(name.clone(), at);
        // §6.3's three-way decision: `{`, a `Method`, or a pattern.
        let header = if self.peek() == TokenKind::LBrace {
            false
        } else {
            self.builder.start(NodeKind::ViewHeader);
            match self.peek() {
                TokenKind::Str => {
                    self.pattern_list()?;
                }
                TokenKind::Word if self.peek_word() == Some("regex") => {
                    self.pattern_list()?;
                }
                TokenKind::Word if self.peek_word().is_some_and(is_method_word) => {
                    self.method_list()?;
                    if !starts_pattern(self.peek(), self.peek_word()) {
                        return Err(ManifestError::MethodsWithoutPattern {
                            at: self.at(),
                            name: name.clone(),
                        });
                    }
                    self.pattern_list()?;
                }
                TokenKind::Word => return Err(self.not_a_method()),
                _ => return Err(self.unexpected("a method, a pattern or `{`")),
            }
            self.builder.finish();
            true
        };
        let opened = self.open_block()?;
        let mut state = ViewState {
            endpoints: u32::from(header),
            ..ViewState::default()
        };
        loop {
            self.newlines()?;
            if self.peek() == TokenKind::Eof {
                return Err(self.unclosed(opened));
            }
            if self.peek() == TokenKind::RBrace {
                break;
            }
            self.view_item(header, &name, &mut state)?;
            self.end_statement()?;
        }
        if state.endpoints == 0 {
            return Err(ManifestError::ViewWithoutEndpoint {
                at: self.position_of(opened),
                name,
            });
        }
        self.close_block(opened)?;
        self.builder.finish();
        Ok(())
    }

    /// `view_item → endpoint | view_directive`.
    fn view_item(
        &mut self,
        header: bool,
        name: &str,
        state: &mut ViewState,
    ) -> Result<(), ManifestError> {
        let Some(word) = self.peek_word() else {
            return Err(self.unexpected("a method or a directive"));
        };
        if is_method_word(word) {
            if header {
                // §6.7's row 8 names the endpoint it refuses, so the methods and
                // the pattern are read before the refusal is built.
                let methods = self.method_list()?;
                let pattern = self.pattern()?;
                let (method, at) = methods.first().cloned().unwrap_or_default();
                return Err(ManifestError::EndpointInHeaderView {
                    at: self.position_of(at),
                    name: name.to_owned(),
                    method,
                    pattern: self.token_text(pattern).to_owned(),
                });
            }
            return self.endpoint(state);
        }
        match word {
            "body" => {
                if state.body {
                    return Err(ManifestError::DuplicateBody { at: self.at() });
                }
                state.body = true;
                self.body_directive()
            }
            "use" => self.use_directive(),
            "egress" => self.egress(),
            "prefork" => self.prefork(),
            "postgres" => self.store_grant(Some(state)),
            "workers" => Err(ManifestError::WorkersRemoved { at: self.at() }),
            // §6.3: the method-vs-directive decision is one bit, so a word that
            // is no keyword of the language can only be a method attempt here —
            // and methods are upper-case.
            other if !is_keyword(other) => Err(self.not_a_method()),
            other => Err(ManifestError::NotADirectiveHere {
                at: self.at(),
                word: other.to_owned(),
                block: "a view",
                takes: "`body`, `use`, `egress`, `prefork`, `postgres` and `METHOD \"pattern\"`",
            }),
        }
    }

    /// `endpoint → methods pattern endpoint_block?`.
    pub(super) fn endpoint(&mut self, state: &mut ViewState) -> Result<(), ManifestError> {
        self.builder.start(NodeKind::Endpoint);
        self.method_list()?;
        self.pattern()?;
        if self.peek() == TokenKind::LBrace {
            self.builder.start(NodeKind::EndpointBlock);
            let opened = self.open_block()?;
            let mut body = false;
            loop {
                self.newlines()?;
                if self.peek() == TokenKind::Eof {
                    return Err(self.unclosed(opened));
                }
                if self.peek() == TokenKind::RBrace {
                    break;
                }
                match self.peek_word() {
                    Some("body") => {
                        if body {
                            return Err(ManifestError::DuplicateEndpointBody { at: self.at() });
                        }
                        body = true;
                        self.body_directive()?;
                    }
                    Some("postgres") => {
                        return Err(ManifestError::GrantIsPerView { at: self.at() });
                    }
                    Some("workers") => return Err(ManifestError::WorkersRemoved { at: self.at() }),
                    Some(other) => {
                        return Err(ManifestError::NotADirectiveHere {
                            at: self.at(),
                            word: other.to_owned(),
                            block: "an endpoint",
                            takes: "`body`",
                        });
                    }
                    None => return Err(self.unexpected("`body`")),
                }
                self.end_statement()?;
            }
            self.close_block(opened)?;
            self.builder.finish();
        }
        self.builder.finish();
        state.endpoints = state.endpoints.saturating_add(1);
        Ok(())
    }

    /// `body → 'body' codec ( 'unvalidated' )?`.
    pub(super) fn body_directive(&mut self) -> Result<(), ManifestError> {
        self.builder.start(NodeKind::Body);
        self.bump()?;
        let codec = match self.peek() {
            TokenKind::Word => match self.peek_word() {
                Some(codec @ ("json" | "form" | "none" | "raw")) => {
                    self.bump()?;
                    codec
                }
                Some("workers") => return Err(ManifestError::WorkersRemoved { at: self.at() }),
                Some(other) => {
                    return Err(ManifestError::UnknownCodec {
                        at: self.at(),
                        codec: other.to_owned(),
                    });
                }
                None => return Err(self.unexpected("a codec")),
            },
            TokenKind::Newline | TokenKind::Semi | TokenKind::RBrace | TokenKind::Eof => {
                return Err(ManifestError::BodyNeedsCodec { at: self.at() });
            }
            _ => return Err(self.unexpected("a codec")),
        };
        if self.peek_word() == Some("unvalidated") {
            if codec != "raw" {
                return Err(ManifestError::UnvalidatedNeedsRaw {
                    at: self.at(),
                    codec: codec.to_owned(),
                });
            }
            self.bump()?;
        }
        self.builder.finish();
        Ok(())
    }

    /// `use → 'use' Word (',' Word)*`.
    fn use_directive(&mut self) -> Result<(), ManifestError> {
        self.builder.start(NodeKind::Use);
        self.bump()?;
        self.comma_list("a trait name", starts_word, Parser::trait_name)?;
        self.builder.finish();
        Ok(())
    }

    /// `egress → 'egress' 'any'`.
    pub(super) fn egress(&mut self) -> Result<(), ManifestError> {
        self.builder.start(NodeKind::Egress);
        self.bump()?;
        if self.peek_word() != Some("any") {
            return Err(self.unexpected("`any`"));
        }
        self.bump()?;
        self.builder.finish();
        Ok(())
    }

    /// `prefork → 'prefork'`.
    pub(super) fn prefork(&mut self) -> Result<(), ManifestError> {
        self.builder.start(NodeKind::Prefork);
        self.bump()?;
        self.builder.finish();
        Ok(())
    }
}
