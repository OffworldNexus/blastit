//! Merging proposed grants into existing targets, and checking each table, column and function can be written.

use blastit_sqlpolicy::{Columns, TableGrants};

use super::*;
use crate::blastfile::ProposedGrant;
use crate::edit::EditError;

/// Adds a grant to a view the edit creates, merging a repeated proposal.
pub(super) fn merge_target(
    grants: &mut Vec<GrantTarget>,
    store: Option<String>,
    fresh: Vec<String>,
    tables: TableGrants,
) {
    match grants.iter_mut().find(|target| target.store == store) {
        Some(target) => {
            for query in fresh {
                if !target.queries.contains(&query) {
                    target.queries.push(query);
                }
            }
            target.tables.merge_from(&tables);
        }
        None => grants.push(GrantTarget {
            store,
            queries: fresh,
            tables,
        }),
    }
}

/// Merges a repeated proposal for one view and store into one patch.
pub(super) fn merge_patch(
    patches: &mut Vec<Patch>,
    view: &str,
    store: Option<String>,
    fresh: Vec<String>,
    tables: Option<TableGrants>,
) {
    match patches
        .iter_mut()
        .find(|patch| patch.view == view && patch.store == store)
    {
        Some(patch) => {
            for query in fresh {
                if !patch.queries.contains(&query) {
                    patch.queries.push(query);
                }
            }
            if let Some(tables) = tables {
                patch.tables.merge_from(&tables);
            }
        }
        None => patches.push(Patch {
            view: view.to_owned(),
            store,
            queries: fresh,
            tables: tables.unwrap_or_default(),
        }),
    }
}

/// The table/column and function scope a proposal names, as the model holds it
/// (§13.1's spellings), refusing a name the file cannot write.
///
/// A `Word` is `[A-Za-z0-9_-]` (§5.1), so a quoted identifier, a
/// schema-qualified table or a name with a space has no spelling in a grant
/// block; an empty column list grants nothing and would be a misleading line.
/// Both are refused before anything is spliced, naming the view and the store.
pub(super) fn table_scope(
    proposed: &ProposedGrant,
    view: &str,
    store: &str,
) -> Result<TableGrants, EditError> {
    for table in proposed.tables.keys() {
        if !writable_table(table) {
            return Err(EditError::UnwritableGrantName {
                view: view.to_owned(),
                store: store.to_owned(),
                what: "table",
                name: table.clone(),
            });
        }
    }
    for (table, grant) in &proposed.tables {
        for (operation, columns) in [
            ("select", &grant.select),
            ("insert", &grant.insert),
            ("update", &grant.update),
        ] {
            let Some(Columns::List(names)) = columns else {
                continue;
            };
            if names.is_empty() {
                return Err(EditError::EmptyColumnList {
                    view: view.to_owned(),
                    store: store.to_owned(),
                    table: table.clone(),
                    operation,
                });
            }
            for column in names {
                if !writable_word(column) {
                    return Err(EditError::UnwritableGrantName {
                        view: view.to_owned(),
                        store: store.to_owned(),
                        what: "column",
                        name: column.clone(),
                    });
                }
            }
        }
    }
    for function in &proposed.functions {
        if !writable_function(function) {
            return Err(EditError::UnwritableGrantName {
                view: view.to_owned(),
                store: store.to_owned(),
                what: "function",
                name: function.clone(),
            });
        }
    }
    Ok(TableGrants::new(
        proposed.tables.clone(),
        proposed.functions.iter().cloned(),
    ))
}

/// Whether a table name is one `Word` (§13.1 writes `select products`).
///
/// A schema-qualified name is not: the grant grammar reads one word, and
/// `TableGrants` already drops a leading `public.`, so a table in another
/// schema has no spelling here.
fn writable_table(name: &str) -> bool {
    writable_word(name)
}

/// Whether one column name is a `Word`.
fn writable_word(name: &str) -> bool {
    let mut bytes = name.bytes();
    match bytes.next() {
        Some(first) if first.is_ascii_alphanumeric() || first == b'_' => {}
        _ => return false,
    }
    bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

/// Whether a function name is `Word ('.' Word)*`, the grammar's spelling.
fn writable_function(name: &str) -> bool {
    !name.is_empty() && name.split('.').all(writable_word)
}
