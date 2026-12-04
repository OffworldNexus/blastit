//! Lowering of grants: a view's `postgres` and table grants, and the proxy grant each one becomes.

use std::collections::{BTreeMap, BTreeSet};

use blastit_sqlpolicy::{Columns, TableGrant, TableGrants, normalize};

use super::*;
use crate::blastfile::syntax::{Element, NodeId, NodeKind};
use crate::blastfile::tokens::{TokenKind, raw_value, str_value};
use crate::error::{Location, ManifestError};
use crate::model::{Grant, PgGrant, Protocol, Proxy, ProxyName, QuerySite, UnresolvedGrant};

impl<'a> Lowering<'a> {
    /// The `store_grant`s directly under `node`, merged per store.
    pub(super) fn grants_of(
        &mut self,
        node: NodeId,
        location: &Location,
    ) -> Result<BTreeMap<ProxyName, Grant>, ManifestError> {
        let mut grants: BTreeMap<ProxyName, Grant> = BTreeMap::new();
        let nodes: Vec<NodeId> = self.cst.grants(node).collect();
        for grant in nodes {
            if let Some((proxy, grant)) = self.grant(grant, location)? {
                match grants.get_mut(&proxy) {
                    Some(existing) => existing.merge_from(&grant),
                    None => {
                        grants.insert(proxy, grant);
                    }
                }
            }
        }
        Ok(grants)
    }

    /// One `store_grant` → one `(store, Grant)` (§13.1).
    ///
    /// `None` when the grant names a store nothing declares: the grant is
    /// recorded in `unresolved` and `validate` reports it, exactly as the
    /// retired reader's group message does (§7.3, §11.3, §13.1).
    pub(super) fn grant(
        &mut self,
        node: NodeId,
        location: &Location,
    ) -> Result<Option<(ProxyName, Grant)>, ManifestError> {
        let mut store: Option<&str> = None;
        let mut unrestricted = false;
        for word in self.cst.words(node).skip(1) {
            match word {
                "unrestricted" => unrestricted = true,
                name if store.is_none() => store = Some(name),
                _ => {}
            }
        }
        let proxy = match store {
            Some(name) => ProxyName::from(name),
            None => ProxyName::from(DEFAULT_STORE),
        };
        let Some(protocol) = self.proxies.get(&proxy).map(Proxy::protocol) else {
            self.unresolved
                .push(UnresolvedGrant::new(proxy, location.clone()));
            return Ok(None);
        };
        let grant = match protocol {
            Protocol::Postgresql => {
                if unrestricted {
                    PgGrant::unrestricted()
                } else {
                    self.pg_grant(node)?
                }
            }
        };
        Ok(Some((proxy, Grant::Postgresql(grant))))
    }

    /// A `grant_block` → `PgGrant` (§13.1).
    ///
    /// The block's children are walked in source order, one clause at a time:
    /// a clause keyword starts a clause at the start of a statement, and its
    /// items follow until the next statement. A `Newline` right after a `,`
    /// continues the list (§6.6) and stays in the tree, so it is skipped for
    /// structure and never ends the clause.
    fn pg_grant(&self, node: NodeId) -> Result<PgGrant, ManifestError> {
        let mut queries: Vec<String> = Vec::new();
        // §13.4.5: one site per `queries` entry, pushed in the same branch so
        // the two vectors can never drift.
        let mut sites: Vec<QuerySite> = Vec::new();
        let mut transaction_control = false;
        let mut tables: BTreeMap<String, TableGrant> = BTreeMap::new();
        let mut functions: Vec<String> = Vec::new();

        let Some(block) = self.cst.first_of_kind(node, NodeKind::GrantBlock) else {
            return Ok(PgGrant::new(Vec::new(), false));
        };

        let mut clause = Clause::None;
        let mut at_start = true;
        let mut after_comma = false;
        // `functions a.b` is one name: a `.` joins the word before it to the one
        // after it (§6.1's `function → Word ('.' Word)*`).
        let mut joined = false;
        for (child, element) in self.cst.child_elements(block) {
            match element {
                Element::Trivia(_) => {}
                Element::Token(token) => match self.cst.token_kind(token) {
                    Some(TokenKind::Newline | TokenKind::Semi) => {
                        joined = false;
                        if after_comma {
                            after_comma = false;
                        } else {
                            at_start = true;
                            clause = Clause::None;
                        }
                    }
                    Some(TokenKind::Comma) => {
                        joined = false;
                        after_comma = true;
                    }
                    Some(TokenKind::Dot) => joined = true,
                    Some(TokenKind::Word) => {
                        let text = self.cst.token_text(token);
                        if at_start {
                            at_start = false;
                            after_comma = false;
                            joined = false;
                            clause = match text {
                                "transactions" => {
                                    transaction_control = true;
                                    Clause::None
                                }
                                "functions" => Clause::Functions,
                                "select" => Clause::Select,
                                "insert" => Clause::Insert,
                                "update" => Clause::Update,
                                "delete" => Clause::Delete,
                                "query" => Clause::Query,
                                _ => return Err(self.broken(block, "a grant")),
                            };
                        } else {
                            after_comma = false;
                            match clause {
                                Clause::Functions if joined => match functions.last_mut() {
                                    Some(last) => {
                                        last.push('.');
                                        last.push_str(text);
                                    }
                                    None => functions.push(text.to_owned()),
                                },
                                Clause::Functions => functions.push(text.to_owned()),
                                Clause::Delete => {
                                    tables.entry(text.to_owned()).or_default().delete = true;
                                }
                                _ => return Err(self.broken(block, "a grant item")),
                            }
                            joined = false;
                        }
                    }
                    _ => {}
                },
                Element::Node { .. } => {
                    after_comma = false;
                    match self.cst.kind(child) {
                        Some(NodeKind::TableGrant) => {
                            let (table, columns) = self.table_grant(child)?;
                            let entry = tables.entry(table).or_default();
                            let slot = match clause {
                                Clause::Select => &mut entry.select,
                                Clause::Insert => &mut entry.insert,
                                Clause::Update => &mut entry.update,
                                _ => {
                                    return Err(
                                        self.broken(child, "a `select`, `insert` or `update`")
                                    );
                                }
                            };
                            *slot = Some(merge_columns(slot.take(), columns));
                        }
                        Some(NodeKind::Query) => {
                            let token = self
                                .cst
                                .child_tokens(child)
                                .find(|token| {
                                    matches!(
                                        self.cst.token_kind(*token),
                                        Some(TokenKind::Str | TokenKind::RawStr)
                                    )
                                })
                                .ok_or_else(|| self.broken(child, "a `'…'` or `\"…\"` string"))?;
                            let text = self.cst.token_text(token);
                            let span = self
                                .cst
                                .token_span(token)
                                .ok_or_else(|| self.broken(child, "a `'…'` or `\"…\"` string"))?;
                            // §13.4.5: the origin is the first character
                            // **inside** the opening quote, so an inner offset
                            // of `0` is the statement's first character (and
                            // `query ''` points at its closing quote), and
                            // `interior` is that character's byte range up to
                            // the closing quote.
                            let start = span.start.saturating_add(1).min(span.end);
                            let end = span.end.saturating_sub(1).max(start);
                            let at = self.position_of(start);
                            // §13.1: either spelling is accepted and stored
                            // without its quotes, normalised by the one
                            // `blastit_sqlpolicy::normalize`. The site keeps
                            // the decoded text *before* that pass, because the
                            // normalised text's offsets are not the file's.
                            let raw = if text.starts_with('\'') {
                                raw_value(text).to_owned()
                            } else {
                                str_value(text)
                            };
                            let escapes = if text.starts_with('"') {
                                escape_indices(text)
                            } else {
                                Vec::new()
                            };
                            let sql = normalize(&raw);
                            // §13.4.5's dedupe: the first spelling of an entry
                            // keeps the only site, so a duplicate has none and
                            // gets no second diagnostic.
                            if !queries.contains(&sql) {
                                queries.push(sql);
                                sites.push(QuerySite {
                                    at,
                                    interior: start..end,
                                    escapes,
                                    raw,
                                });
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        Ok(PgGrant::new(queries, transaction_control)
            .with_query_sites(sites)
            .with_tables(TableGrants::new(tables, functions)))
    }

    /// One `table_grant` → its table and its columns (§13.1).
    ///
    /// A table with no `(…)` list is `Columns::All`; one with a list is exactly
    /// that list, in a set so a repeated column is one entry.
    pub(super) fn table_grant(&self, node: NodeId) -> Result<(String, Columns), ManifestError> {
        let mut words = self.cst.words(node);
        let table = words
            .next()
            .ok_or_else(|| self.broken(node, "a table name"))?
            .to_owned();
        let columns: BTreeSet<String> = words.map(str::to_owned).collect();
        let columns = if columns.is_empty() {
            Columns::All
        } else {
            Columns::List(columns)
        };
        Ok((table, columns))
    }

    // ---- 4. views (§7.3, §8.4, §10.3) -----------------------------------
}
