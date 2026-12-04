//! Grant checks: `unrestricted`, table grants, `query` statements and the grant-query rules (§13).

use std::collections::HashSet;

use crate::error::{Location, ManifestError, Position};
use crate::model::{Manifest, PgGrant, ProxyName};

use blastit_sqlpolicy::{
    KNOWN_STATIC_SETUP_SQL, MAX_TEMPLATE_PARSES, TemplateError, check_template, has_quoted_literal,
    is_system_table, literal_offset, normalize,
};

/// Every grant must name a declared proxy.
///
/// A grant on a proxy whose own declaration failed is not reported again: the
/// declaration error is already in the list.
pub(super) fn check_grants(manifest: &Manifest, errors: &mut Vec<ManifestError>) {
    for unresolved in manifest.unresolved_grants() {
        errors.push(ManifestError::GrantOnUnknownProxy {
            location: unresolved.location().clone(),
            proxy: unresolved.proxy().clone(),
        });
    }
}

/// The two rules an `unrestricted = true` grant has to obey (§6): it is only
/// allowed inline on a route, and it takes no queries.
///
/// A group can be attached to every route at once, so an unrestricted grant
/// there could turn the whole manifest into one sandbox — the opposite of what
/// the file is for. Inline, it reaches exactly one route and one proxy, and a
/// query list next to it could only ever suggest a restriction that is not
/// there.
pub(super) fn check_unrestricted(manifest: &Manifest, errors: &mut Vec<ManifestError>) {
    for (name, group) in manifest.groups() {
        for (proxy, grant) in group.grants() {
            let Some(grant) = grant.as_postgresql() else {
                continue;
            };
            if !grant.is_unrestricted() {
                continue;
            }
            let location = Location::Group(name.clone());
            errors.push(ManifestError::UnrestrictedGroup {
                location: location.clone(),
                proxy: proxy.clone(),
            });
            // A grant that does both is wrong twice; both are reported.
            if !grant.queries().is_empty() {
                errors.push(ManifestError::UnrestrictedWithQueries {
                    location,
                    proxy: proxy.clone(),
                });
            }
        }
    }
    for (index, route) in manifest.routes().iter().enumerate() {
        for (proxy, grant) in route.grants() {
            let Some(grant_pg) = grant.as_postgresql() else {
                continue;
            };
            let location = Location::Route {
                index,
                name: route.name().to_string(),
            };
            if !grant_pg.is_unrestricted() {
                continue;
            }
            if !grant_pg.queries().is_empty() {
                errors.push(ManifestError::UnrestrictedWithQueries {
                    location: location.clone(),
                    proxy: proxy.clone(),
                });
            }
            if !grant_pg.tables().tables().is_empty() {
                errors.push(ManifestError::UnrestrictedWithContent {
                    location: location.clone(),
                    proxy: proxy.clone(),
                    what: "tables",
                });
            }
            if grant_pg.tables().functions().next().is_some() {
                errors.push(ManifestError::UnrestrictedWithContent {
                    location,
                    proxy: proxy.clone(),
                    what: "functions",
                });
            }
        }
    }
}

/// A table grant may name any table except a system catalogue (§6, D7).
///
/// The analysis refuses a qualified `pg_catalog`/`information_schema` name and
/// any **unqualified** name that resolves into one — `pg_class` (because
/// `pg_catalog` is first on the search path) and the `information_schema` views
/// — so an entry naming one could only read as a capability it is not.
pub(super) fn check_table_grants(manifest: &Manifest, errors: &mut Vec<ManifestError>) {
    let mut check = |location: &Location, proxy: &ProxyName, grant: &PgGrant| {
        for table in grant.tables().tables().keys() {
            let qualified = table.contains('.');
            let system = table.starts_with("pg_catalog.")
                || table.starts_with("information_schema.")
                || table == "pg_catalog"
                || table == "information_schema"
                // An unqualified key is the one the analysis would refuse: the
                // name a statement names cannot keep a schema.
                || (!qualified && is_system_table(table));
            if system {
                errors.push(ManifestError::UnusableTable {
                    location: location.clone(),
                    proxy: proxy.clone(),
                    table: table.clone(),
                });
            }
        }
    };
    for (name, group) in manifest.groups() {
        for (proxy, grant) in group.grants() {
            if let Some(grant) = grant.as_postgresql() {
                check(&Location::Group(name.clone()), proxy, grant);
            }
        }
    }
    for (index, route) in manifest.routes().iter().enumerate() {
        let location = Location::Route {
            index,
            name: route.name().to_string(),
        };
        for (proxy, grant) in route.grants() {
            if let Some(grant) = grant.as_postgresql() {
                check(&location, proxy, grant);
            }
        }
    }
}

/// A `queries` entry may never hold a redacted `…` placeholder or an inline
/// quoted literal (`R24`, `ADR-0003`), and it has to parse as one statement
/// once its template is expanded (`R31`–`R35`, §13.4.3).
///
/// An exact grant is compared and run as written, so a statement carrying a
/// value would both commit that value to the repository and match only that one
/// value. `--learn` refuses such statements instead of writing them, and
/// `KNOWN_STATIC_SETUP_SQL` is the one fixed pair of protocol statements that
/// may keep its literal. Neither message prints the entry: printing it is what
/// the rule forbids.
///
/// The checks run in one `if … else if … else` chain — redacted `…`, then
/// inline literal, then the template — because **one entry gets one sentence**
/// (§18.1): a statement holding `…` does not parse, so running the template
/// check after it would print two sentences for one defect. Every site comes
/// from the entry's [`crate::QuerySite`] and the offset the check reported; a
/// grant no document wrote has `Position::NONE` and renders without a prefix.
pub(super) fn check_queries(manifest: &Manifest, errors: &mut Vec<ManifestError>) {
    // §13.4.2's parse cap is per file, so the set of statements already parsed
    // is shared by every grant the two loops below visit. The keys borrow the
    // document, so the set costs one pointer per distinct entry.
    let mut parsed: HashSet<&str> = HashSet::new();
    for (name, group) in manifest.groups() {
        for (proxy, grant) in group.grants() {
            if let Some(grant) = grant.as_postgresql() {
                check_grant_queries(
                    &Location::Group(name.clone()),
                    proxy,
                    grant,
                    &mut parsed,
                    errors,
                );
            }
        }
    }
    for (index, route) in manifest.routes().iter().enumerate() {
        let location = Location::Route {
            index,
            name: route.name().to_string(),
        };
        for (proxy, grant) in route.grants() {
            if let Some(grant) = grant.as_postgresql() {
                check_grant_queries(&location, proxy, grant, &mut parsed, errors);
            }
        }
    }
}

/// The query rules of one grant, in the order §18.1 pins.
fn check_grant_queries<'a>(
    location: &Location,
    proxy: &ProxyName,
    grant: &'a PgGrant,
    parsed: &mut HashSet<&'a str>,
    errors: &mut Vec<ManifestError>,
) {
    for (rule, query) in grant.queries().iter().enumerate() {
        let site = grant.query_sites().get(rule);
        // The raw text the developer wrote, before `normalize`: its offsets are
        // the file's, while the normalised text's are not (§13.4.5).
        let raw = site.map_or(query.as_str(), |site| site.raw.as_str());
        let at = |offset: u32| site.map_or(Position::NONE, |site| site.position_at(offset));
        // The two shape refusals keep reading the normalised statement, which
        // is what they have always compared; only their site comes from `raw`.
        let normalised = normalize(query);
        if normalised.contains('…') {
            errors.push(ManifestError::RedactedQueryPlaceholder {
                location: location.clone(),
                proxy: proxy.clone(),
                rule,
                at: at(redaction_offset(raw)),
            });
        } else if has_quoted_literal(&normalised)
            && !KNOWN_STATIC_SETUP_SQL.contains(&normalised.as_str())
        {
            errors.push(ManifestError::LiteralQuery {
                location: location.clone(),
                proxy: proxy.clone(),
                rule,
                // The first literal's quote, or the statement's own origin
                // when there is none: never `NONE` for a parsed document
                // (§18.1).
                at: at(literal_offset(raw).unwrap_or(0)),
            });
        } else if parsed.insert(raw) {
            // §13.4.2: the 4097th distinct entry in a file is refused at its
            // own origin instead of being parsed, which keeps a huge file from
            // costing one parse per entry.
            if parsed.len() > MAX_TEMPLATE_PARSES {
                let refusal = TemplateError::too_many_queries();
                errors.push(ManifestError::QueryTemplate {
                    at: at(refusal.offset()),
                    kind: refusal.kind(),
                });
            } else if let Err(error) = check_template(raw) {
                errors.push(ManifestError::QueryTemplate {
                    at: at(error.offset()),
                    kind: error.kind(),
                });
            }
        }
    }
}

/// The character offset of the first `…` in a statement, for the
/// `RedactedQueryPlaceholder` refusal's site (§18.1).
///
/// A `…` is not transitive through any escape, so the first one is the
/// placeholder a copied `sql.denied` line left behind. There is none only for a
/// grant built by [`PgGrant::new`], whose stored text an author never wrote.
fn redaction_offset(raw: &str) -> u32 {
    raw.chars()
        .position(|character| character == '…')
        .and_then(|index| u32::try_from(index).ok())
        .unwrap_or(0)
}
