//! The edit plan: the insertion site, the grant and view targets, and the splice a plan builds (§14.5).

use std::collections::BTreeSet;

use blastit_sqlpolicy::TableGrants;

use super::*;
use crate::blastfile::BlastfileEdits;
use crate::blastfile::lower::DEFAULT_STORE;
use crate::blastfile::pattern::{self};
use crate::blastfile::syntax::Cst;
use crate::edit::EditError;
use crate::error::Position;
use crate::model::{Grant, Manifest, PgGrant, ProxyName};

/// Where the new views go (§14.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Insertion {
    /// Immediately above the view at this index: the first catch-all.
    Above(usize),
    /// At the end of the document.
    End,
}

/// The `queries` one store's block gains.
pub(super) struct GrantTarget {
    /// The store's name, or `None` for the unnamed `postgres { … }` block.
    pub(super) store: Option<String>,
    pub(super) queries: Vec<String>,
    /// The table/column and function scope the block declares (§13.1).
    pub(super) tables: TableGrants,
}

/// A `view` block to insert.
pub(super) struct NewView {
    pub(super) name: String,
    pub(super) methods: Vec<String>,
    pub(super) patterns: Vec<String>,
    pub(super) grants: Vec<GrantTarget>,
}

/// A grant to merge into a view the document already declares.
pub(super) struct Patch {
    pub(super) view: String,
    /// The store's name, or `None` for the unnamed `postgres { … }` block.
    pub(super) store: Option<String>,
    pub(super) queries: Vec<String>,
    /// The **merged** table/function scope: what the block declares after this
    /// edit, so the splice can rewrite the directives rather than add a second
    /// one (§14.5's P4).
    pub(super) tables: TableGrants,
}

/// One splice: replace `[start, end)` with `text`, or insert at `start` when
/// `end == start`.
#[derive(Clone, Debug)]
pub(super) struct Splice {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) text: String,
}

impl Splice {
    /// Text inserted at `at`, replacing nothing.
    pub(super) fn insert(at: usize, text: String) -> Self {
        Self {
            start: at,
            end: at,
            text,
        }
    }

    /// `[start, end)` replaced by `text` (an empty `text` deletes it).
    pub(super) fn replace(start: usize, end: usize, text: &str) -> Self {
        Self {
            start,
            end,
            text: text.to_owned(),
        }
    }
}

/// Everything an edits set resolves to against one document.
pub(super) struct Plan {
    pub(super) insert: Insertion,
    pub(super) new_views: Vec<NewView>,
    pub(super) patches: Vec<Patch>,
}

impl Plan {
    /// Whether the edits have nothing to add, which makes the run a no-op.
    pub(super) fn is_noop(&self) -> bool {
        self.new_views.is_empty() && self.patches.is_empty()
    }

    /// Resolves `edits` against the lowered document.
    pub(super) fn build(manifest: &Manifest, edits: &BlastfileEdits) -> Result<Self, EditError> {
        let mut new_views: Vec<NewView> = Vec::new();
        let mut names: BTreeSet<String> = BTreeSet::new();

        for proposed in &edits.views {
            if !valid_view_name(&proposed.name) {
                return Err(EditError::InvalidRouteName {
                    name: proposed.name.clone(),
                });
            }
            if !names.insert(proposed.name.clone()) {
                return Err(EditError::DuplicateProposedRoute {
                    name: proposed.name.clone(),
                });
            }
            if proposed.patterns.is_empty() {
                return Err(EditError::EmptyPath {
                    name: proposed.name.clone(),
                });
            }
            let mut path: Vec<String> = Vec::new();
            for (rule, pattern) in proposed.patterns.iter().enumerate() {
                if pattern.is_empty() {
                    return Err(EditError::EmptyPattern {
                        name: proposed.name.clone(),
                        rule,
                    });
                }
                match pattern::compile(pattern, Position::NONE) {
                    Ok(compiled) => path.push(compiled.fragment().to_owned()),
                    Err(_) => {
                        return Err(EditError::InvalidPattern {
                            name: proposed.name.clone(),
                            rule,
                        });
                    }
                }
            }
            for method in &proposed.methods {
                if !valid_method(method) {
                    return Err(EditError::InvalidMethod {
                        name: proposed.name.clone(),
                        method: method.clone(),
                    });
                }
            }
            let methods = normalised_methods(&proposed.methods);
            match view_routes(manifest, &proposed.name) {
                Some(existing) => {
                    // A view the document already declares with this exact
                    // shape is the same proposal twice: nothing to insert.
                    let same = existing.iter().all(|route| {
                        route.path() == path.as_slice() && route.methods() == methods.as_deref()
                    });
                    if !same {
                        return Err(EditError::RouteConflict {
                            name: proposed.name.clone(),
                        });
                    }
                }
                None => new_views.push(NewView {
                    name: proposed.name.clone(),
                    methods: proposed.methods.clone(),
                    patterns: proposed.patterns.clone(),
                    grants: Vec::new(),
                }),
            }
        }

        let mut patches: Vec<Patch> = Vec::new();
        for proposed in &edits.grants {
            let store_name = proposed.store.as_deref().unwrap_or(DEFAULT_STORE);
            if manifest.proxy(store_name).is_none() {
                return Err(EditError::UnknownProxy {
                    route: proposed.view.clone(),
                    proxy: store_name.to_owned(),
                });
            }
            let fresh = normalise_queries(&proposed.view, store_name, &proposed.queries)?;
            let proposed_tables = table_scope(proposed, &proposed.view, store_name)?;
            if fresh.is_empty() && proposed_tables.is_empty() {
                continue;
            }
            if let Some(view) = new_views.iter_mut().find(|view| view.name == proposed.view) {
                merge_target(
                    &mut view.grants,
                    proposed.store.clone(),
                    fresh,
                    proposed_tables,
                );
                continue;
            }
            let Some(routes) = view_routes(manifest, &proposed.view) else {
                return Err(EditError::MissingRoute {
                    route: proposed.view.clone(),
                    proxy: store_name.to_owned(),
                });
            };
            let store = ProxyName::from(store_name);
            let existing = routes
                .first()
                .and_then(|route| route.grant(&store))
                .and_then(Grant::as_postgresql);
            if existing.is_some_and(PgGrant::is_unrestricted) {
                return Err(EditError::UnrestrictedGrant {
                    route: proposed.view.clone(),
                    proxy: store_name.to_owned(),
                });
            }
            let written: &[String] = existing.map(PgGrant::queries).unwrap_or(&[]);
            let fresh = fresh_queries(written, &fresh);
            // The merged scope is what the block must declare afterwards; an
            // identical proposal therefore changes nothing.
            let mut merged = existing.map(PgGrant::tables).cloned().unwrap_or_default();
            merged.merge_from(&proposed_tables);
            let tables_changed = existing.map(PgGrant::tables) != Some(&merged);
            if fresh.is_empty() && !tables_changed {
                continue;
            }
            merge_patch(
                &mut patches,
                &proposed.view,
                proposed.store.clone(),
                fresh,
                tables_changed.then_some(merged),
            );
        }

        let insert = match catch_all_view(manifest) {
            Some(index) => Insertion::Above(index),
            None => Insertion::End,
        };
        Ok(Self {
            insert,
            new_views,
            patches,
        })
    }

    /// Produces the edited document, splicing only whole lines.
    pub(super) fn render(&self, cst: &Cst, source: &str) -> Result<String, EditError> {
        let eol = line_ending(source);
        let mut splices: Vec<Splice> = Vec::new();
        for patch in &self.patches {
            splices.push(patch_splice(cst, source, patch, eol)?);
            if let Some(more) = table_splice(cst, source, patch, eol)? {
                splices.extend(more);
            }
        }
        if !self.new_views.is_empty() {
            let (offset, text) = self.views_splice(cst, source, eol)?;
            splices.push(Splice::insert(offset, text));
        }
        splices.sort_by_key(|splice| splice.start);

        let mut out = String::with_capacity(source.len().saturating_add(256));
        let mut cursor = 0;
        for splice in splices {
            let head = source
                .get(cursor..splice.start)
                .ok_or(EditError::Verification {
                    section: "the insertion points",
                })?;
            out.push_str(head);
            out.push_str(&splice.text);
            cursor = splice.end;
        }
        out.push_str(source.get(cursor..).ok_or(EditError::Verification {
            section: "the insertion points",
        })?);
        Ok(out)
    }

    /// The splice that inserts every new view (§14.5's first two rows).
    fn views_splice(
        &self,
        cst: &Cst,
        source: &str,
        eol: &str,
    ) -> Result<(usize, String), EditError> {
        let mut block = String::new();
        for (index, view) in self.new_views.iter().enumerate() {
            if index > 0 {
                block.push_str(eol);
            }
            block.push_str(&render_view(view, eol));
        }

        match self.insert {
            Insertion::Above(index) => {
                let view = cst.views().nth(index).ok_or(EditError::Verification {
                    section: "the views",
                })?;
                let first = cst
                    .first_token(view)
                    .and_then(|token| cst.token_span(token))
                    .ok_or(EditError::Verification {
                        section: "the views",
                    })?;
                let at = comment_run_start(source, line_start(source, first.start as usize));
                let mut text = block;
                if at > 0 && !previous_line_blank(source, at) {
                    text.insert_str(0, eol);
                }
                if !blank_line_at(source, at) {
                    text.push_str(eol);
                }
                Ok((at, text))
            }
            Insertion::End => {
                let mut text = String::new();
                if !source.is_empty() {
                    if !source.ends_with('\n') {
                        text.push_str(eol);
                    }
                    if !last_line_blank(source) {
                        text.push_str(eol);
                    }
                }
                text.push_str(&block);
                Ok((source.len(), text))
            }
        }
    }
}
