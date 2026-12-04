//! The surgical editor (§14.5): splice one statement into a parsed tree, then
//! prove the result.
//!
//! `--learn` writes into a file a person wrote by hand, so the editor never
//! re-serialises the document. It parses the `Blastfile` once into the one tree
//! of §14.1, resolves the edit to a byte offset that the tree names (the line a
//! `view` starts on, the `}` that closes a `postgres` block), splices whole
//! lines there, and re-parses the result. Every other byte — comments,
//! ordering, quoting, blank lines — is the author's, because it is never
//! touched: the spliced text is the only new text, and the tree's spans are the
//! only offsets the editor uses.
//!
//! The seven rules of §14.5 are the whole editor:
//!
//! * a new view goes immediately above the first method-unrestricted catch-all
//!   view (a comment run directly above it stays above it), else at the end;
//! * a new view's shape is `view <name> <METHOD[, …]> "<pattern>"[, …] { … }`,
//!   methods in the order `--learn` saw them;
//! * a grant lands in the first `postgres [store] { … }` block of that view,
//!   else in a new block at the end of the view, one block per store;
//! * `query '…'` when the statement holds no `'`, `query "…"` (escaped) when it
//!   does, so the writer never emits a file its own reader refuses (R25);
//! * a comment above the insertion point stays above the inserted line,
//!   because comments are elements of the tree, not text the editor reflows.
//!
//! P4 is the postcondition, and it is not optional: [`apply`] re-parses and
//! re-lowers the edited text and compares it with the model the edit intended
//! ([`expected`], which is also what [`super::BlastfileEdits::apply_to`]
//! returns) using [`Manifest::equivalent`]. A mismatch is
//! [`EditError::Verification`] and `apply` returns `Err`, so the caller writes
//! nothing. The comparison covers every field — `static` mounts and the
//! `entrypoint` included — so an edit that cannot reproduce a block refuses
//! instead of dropping it.
//!
//! Nothing here writes `body`: [`super::ProposedView`] and
//! [`super::ProposedGrant`] have no field for it, so "`--learn` never
//! writes `body`" is a property of the types rather than a rule the writer has
//! to remember (§10.1, R11).

use std::collections::{BTreeMap, BTreeSet};

use blastit_sqlpolicy::{KNOWN_STATIC_SETUP_SQL, TableGrants, has_quoted_literal, normalize};

use super::BlastfileEdits;
use super::lower::{self, DEFAULT_STORE};
use super::parser;
use super::pattern::{self, normalise_methods};
use crate::edit::EditError;
use crate::error::Position;
use crate::model::{Grant, Manifest, PgGrant, ProxyName, Route};
mod lines;
mod merge;
mod plan;
mod splice;
mod statement;
use lines::*;
use merge::*;
use plan::*;
use splice::*;
use statement::*;

/// Applies `edits` to `source` and proves the result (§14.5, P4).
///
/// The source is parsed and lowered once, the edit is resolved against that
/// tree, the spliced text is parsed and lowered again, and the two models are
/// compared with [`Manifest::equivalent`]. An edits set with nothing to add
/// returns the source unchanged, which is what makes repeated learning runs
/// byte-identical.
///
/// # Errors
///
/// [`EditError::Source`] when the document does not parse or lower,
/// [`EditError::Verification`] when the splice cannot reproduce the model the
/// edit intended, and the refusal of the rule the edit broke (§14.5's table).
pub(crate) fn apply(source: &str, edits: &BlastfileEdits) -> Result<String, EditError> {
    let cst = parser::parse(source)?;
    let before = lower::lower(&cst, source)?;
    let plan = Plan::build(&before, edits)?;
    if plan.is_noop() {
        return Ok(source.to_string());
    }

    let edited = plan.render(&cst, source)?;
    let after_cst = parser::parse(&edited).map_err(|_| EditError::Verification {
        section: "the document syntax",
    })?;
    let after = lower::lower(&after_cst, &edited).map_err(|_| EditError::Verification {
        section: "the document syntax",
    })?;
    let expected = expected(edits, &before);
    if !after.equivalent(&expected) {
        return Err(EditError::Verification {
            section: first_difference(&after, &expected),
        });
    }
    Ok(edited)
}

/// The manifest `edits` intends, built from `manifest` (§14.5, P4).
///
/// This is the library's own model edit, so the writer and its tests share one
/// oracle instead of re-implementing lowering: the routes are grouped by the
/// view they came from (one `view` with several endpoints is several routes in
/// one sandbox), the grants are merged per store, the new views are inserted at
/// the catch-all's index, and the sandboxes are renumbered by view index, which
/// is what `lower` will do to the edited text.
///
/// A statement `apply` refuses contributes nothing: `apply_edits` validates
/// before it calls this, so an unreachable statement is the only one that can
/// disappear here.
pub(crate) fn expected(edits: &BlastfileEdits, manifest: &Manifest) -> Manifest {
    let mut groups = view_groups(manifest);

    for grant in &edits.grants {
        let store_name = grant.store.as_deref().unwrap_or(DEFAULT_STORE);
        let Ok(proposed) = normalise_queries(&grant.view, store_name, &grant.queries) else {
            continue;
        };
        let scope = TableGrants::new(grant.tables.clone(), grant.functions.iter().cloned());
        if proposed.is_empty() && scope.is_empty() {
            continue;
        }
        let store = ProxyName::from(store_name);
        for group in &mut groups {
            if !group
                .first()
                .is_some_and(|route| route.name() == grant.view)
            {
                continue;
            }
            for route in group.iter_mut() {
                let written: Vec<String> = route
                    .grant(&store)
                    .and_then(Grant::as_postgresql)
                    .map(|grant| grant.queries().to_vec())
                    .unwrap_or_default();
                let fresh = fresh_queries(&written, &proposed);
                let mut merged = route
                    .grant(&store)
                    .and_then(Grant::as_postgresql)
                    .cloned()
                    .unwrap_or_else(|| PgGrant::new(Vec::new(), false));
                let before = merged.tables().clone();
                merged.merge_from(&PgGrant::new(fresh.clone(), false).with_tables(scope.clone()));
                if fresh.is_empty() && merged.tables() == &before {
                    continue;
                }
                *route = with_grant(route, store.clone(), Grant::Postgresql(merged));
            }
        }
    }

    let mut inserted: Vec<Vec<Route>> = Vec::new();
    for view in &edits.views {
        if view_routes(manifest, &view.name).is_some() {
            continue;
        }
        let mut grants: BTreeMap<ProxyName, Grant> = BTreeMap::new();
        for grant in &edits.grants {
            if grant.view != view.name {
                continue;
            }
            let store_name = grant.store.as_deref().unwrap_or(DEFAULT_STORE);
            let Ok(proposed) = normalise_queries(&grant.view, store_name, &grant.queries) else {
                continue;
            };
            let scope = TableGrants::new(grant.tables.clone(), grant.functions.iter().cloned());
            if proposed.is_empty() && scope.is_empty() {
                continue;
            }
            let store = ProxyName::from(store_name);
            let mut merged = grants
                .get(&store)
                .and_then(Grant::as_postgresql)
                .cloned()
                .unwrap_or_else(|| PgGrant::new(Vec::new(), false));
            merged.merge_from(&PgGrant::new(proposed, false).with_tables(scope));
            grants.insert(store, Grant::Postgresql(merged));
        }
        let path: Vec<String> = view
            .patterns
            .iter()
            .filter_map(|pattern| {
                pattern::compile(pattern, Position::NONE)
                    .ok()
                    .map(|compiled| compiled.fragment().to_owned())
            })
            .collect();
        inserted.push(vec![Route::new(
            view.name.clone(),
            path,
            normalised_methods(&view.methods),
            Vec::new(),
            false,
            false,
            grants,
        )]);
    }

    let at = catch_all_view(manifest)
        .unwrap_or(groups.len())
        .min(groups.len());
    let tail = groups.split_off(at);
    groups.extend(inserted);
    groups.extend(tail);

    let routes: Vec<Route> = groups
        .into_iter()
        .enumerate()
        .flat_map(|(index, group)| {
            let sandbox = u32::try_from(index).unwrap_or(u32::MAX);
            group
                .into_iter()
                .map(move |route| route.with_sandbox(sandbox))
        })
        .collect();

    // `from_parts` is the crate's one model builder; every top-level field the
    // edit does not touch is carried across explicitly, so a manifest with an
    // `app`, a `preload`, mounts or an `entrypoint` compares equal after the
    // edit instead of losing them to a default.
    Manifest::from_parts(
        manifest.version(),
        manifest.global_groups().to_vec(),
        manifest.proxies().clone(),
        manifest.groups().clone(),
        routes,
    )
    .with_app(manifest.app().map(str::to_owned))
    .with_name(manifest.name().map(str::to_owned))
    .with_preload(manifest.preload().to_vec())
    .with_mounts(manifest.mounts().to_vec())
    .with_php(manifest.php().cloned())
}

/// The routes of `manifest`, grouped by the view that produced them.
///
/// `lower` numbers one sandbox per view and pushes that view's routes
/// consecutively, so a run of routes with one sandbox is one view.
fn view_groups(manifest: &Manifest) -> Vec<Vec<Route>> {
    let mut groups: Vec<Vec<Route>> = Vec::new();
    for route in manifest.routes() {
        let same = groups
            .last()
            .and_then(|group| group.first())
            .is_some_and(|first| first.sandbox() == route.sandbox());
        if same {
            if let Some(group) = groups.last_mut() {
                group.push(route.clone());
            }
        } else {
            groups.push(vec![route.clone()]);
        }
    }
    groups
}

/// The same route with one grant replaced, carrying every other field.
///
/// A rebuild that forgets one of these chains answers a different question than
/// the writer asked: `Route::new` starts `ingress`, `static_policy` and `php` at
/// `None`, so a route with a `static` policy or an `entrypoint` would compare
/// unequal to the parsed one and refuse every edit.
fn with_grant(route: &Route, store: ProxyName, grant: Grant) -> Route {
    let mut grants = route.grants().clone();
    grants.insert(store, grant);
    Route::new(
        route.name().to_owned(),
        route.path().to_vec(),
        route.methods().map(<[String]>::to_vec),
        route.groups().to_vec(),
        route.egress(),
        route.prefork(),
        grants,
    )
    .with_ingress(route.ingress())
    .with_static(route.static_policy().cloned())
    .with_php(route.php().cloned())
    .with_sandbox(route.sandbox())
}

/// Which section of the model moved, for the postcondition's message.
///
/// The pair is the model the edited text lowered to and the model the edit
/// intended: the arms name where the two diverge, so a splice that lost a mount
/// says "the static mounts" rather than blaming the views every time.
fn first_difference(edited: &Manifest, expected: &Manifest) -> &'static str {
    if edited.routes() != expected.routes() {
        "the views"
    } else if edited.groups() != expected.groups() {
        "the traits"
    } else if edited.proxies() != expected.proxies() {
        "the stores"
    } else if edited.mounts() != expected.mounts() {
        "the static mounts"
    } else if edited.php() != expected.php() {
        "the entrypoint"
    } else {
        "the top-level keys"
    }
}

/// The routes one view lowered to, or `None` when no view has that name.
fn view_routes<'a>(manifest: &'a Manifest, name: &str) -> Option<Vec<&'a Route>> {
    let routes: Vec<&Route> = manifest
        .routes()
        .iter()
        .filter(|route| route.name() == name)
        .collect();
    (!routes.is_empty()).then_some(routes)
}

/// The index of the view that is the method-unrestricted catch-all, if any.
fn catch_all_view(manifest: &Manifest) -> Option<usize> {
    let route = manifest
        .routes()
        .iter()
        .find(|route| route.is_unrestricted_catch_all())?;
    usize::try_from(route.sandbox()).ok()
}

/// The normalised methods a proposal writes, or `None` for "every method".
fn normalised_methods(methods: &[String]) -> Option<Vec<String>> {
    let written: Vec<(&str, Position)> = methods
        .iter()
        .map(|method| (method.as_str(), Position::NONE))
        .collect();
    normalise_methods(&written).ok().flatten()
}

/// A view name is `[a-z0-9][a-z0-9_-]*` (§6.7).
fn valid_view_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    match bytes.next() {
        Some(first) if first.is_ascii_lowercase() || first.is_ascii_digit() => {}
        _ => return false,
    }
    bytes.all(|byte| {
        byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_' || byte == b'-'
    })
}

/// A method is one upper-case word (§8.4), so the written header parses.
fn valid_method(method: &str) -> bool {
    method
        .bytes()
        .next()
        .is_some_and(|byte| byte.is_ascii_uppercase())
        && method
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

/// Normalises proposed statements and refuses the two kinds a grant can never
/// hold (`R24`), without putting either in the message.
fn normalise_queries(
    view: &str,
    store: &str,
    queries: &[String],
) -> Result<Vec<String>, EditError> {
    let mut out: Vec<String> = Vec::new();
    for (index, query) in queries.iter().enumerate() {
        let normalized = normalize(query);
        if normalized.is_empty() {
            return Err(EditError::EmptyQuery {
                route: view.to_owned(),
                proxy: store.to_owned(),
                index,
            });
        }
        if normalized.contains('…') {
            return Err(EditError::RedactedQuery {
                route: view.to_owned(),
                proxy: store.to_owned(),
                index,
            });
        }
        if has_quoted_literal(&normalized) && !KNOWN_STATIC_SETUP_SQL.contains(&normalized.as_str())
        {
            return Err(EditError::LiteralQuery {
                route: view.to_owned(),
                proxy: store.to_owned(),
                index,
            });
        }
        if !out.contains(&normalized) {
            out.push(normalized);
        }
    }
    Ok(out)
}

/// The statements that are not already granted, in proposal order.
fn fresh_queries(written: &[String], proposed: &[String]) -> Vec<String> {
    let already: BTreeSet<String> = written.iter().map(|query| normalize(query)).collect();
    proposed
        .iter()
        .filter(|query| !already.contains(query.as_str()))
        .cloned()
        .collect()
}
