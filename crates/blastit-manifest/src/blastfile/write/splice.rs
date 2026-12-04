//! Splice construction: where a patch's text goes in the source, and the view and table text it renders.

use blastit_sqlpolicy::{Columns, TableGrants};

use super::*;
use crate::blastfile::lower::DEFAULT_STORE;
use crate::blastfile::syntax::{Cst, NodeId, NodeKind};
use crate::edit::EditError;

/// The splice that adds `patch`'s statements to one view's grant block.
pub(super) fn patch_splice(
    cst: &Cst,
    source: &str,
    patch: &Patch,
    eol: &str,
) -> Result<Splice, EditError> {
    let view = view_node(cst, &patch.view).ok_or(EditError::Verification {
        section: "the views",
    })?;
    let statements: Vec<String> = patch
        .queries
        .iter()
        .map(|query| query_statement(query))
        .collect();

    let grant = cst
        .grants(view)
        .find(|grant| same_store(grant_store(cst, *grant), patch.store.as_deref()));
    match grant {
        Some(grant) => {
            let block = cst
                .first_of_kind(grant, NodeKind::GrantBlock)
                .ok_or_else(|| EditError::UnrestrictedGrant {
                    route: patch.view.clone(),
                    proxy: patch
                        .store
                        .clone()
                        .unwrap_or_else(|| DEFAULT_STORE.to_owned()),
                })?;
            let close = block_close(cst, block)?;
            let (at, text) = insertion_at(cst, source, block, close, &statements, eol);
            Ok(Splice::insert(at, text))
        }
        None => {
            let close = block_close(cst, view)?;
            let line = line_start(source, close);
            if source
                .get(line..close)
                .is_some_and(|prefix| prefix.trim().is_empty())
            {
                let item = format!("{}    ", indent_of(source, line));
                let mut text = String::new();
                text.push_str(&item);
                text.push_str(&store_head(patch.store.as_deref()));
                text.push_str(" {");
                text.push_str(eol);
                for statement in &statements {
                    text.push_str(&item);
                    text.push_str("    ");
                    text.push_str(statement);
                    text.push_str(eol);
                }
                text.push_str(&item);
                text.push('}');
                text.push_str(eol);
                Ok(Splice::insert(line, text))
            } else {
                // A one-line view: its body is a `;`-separated list.
                let mut text = String::new();
                let block = format!(
                    "{} {{ {} }}",
                    store_head(patch.store.as_deref()),
                    statements.join("; ")
                );
                if block_is_empty(cst, view) {
                    text.push(' ');
                } else {
                    text.push_str("; ");
                }
                text.push_str(&block);
                let at = trim_spaces_before(source, close);
                Ok(Splice::insert(at, text))
            }
        }
    }
}

/// The splice for one block whose closing `}` is at `close`.
///
/// A `}` that starts its line gets whole lines above it; a one-line block is
/// extended in place, with `;` between statements (and no `;` when the block is
/// empty, because a block cannot start with one).
fn insertion_at(
    cst: &Cst,
    source: &str,
    block: NodeId,
    close: usize,
    statements: &[String],
    eol: &str,
) -> (usize, String) {
    let line = line_start(source, close);
    if source
        .get(line..close)
        .is_some_and(|prefix| prefix.trim().is_empty())
    {
        let indent = format!("{}    ", indent_of(source, line));
        let mut text = String::new();
        for statement in statements {
            text.push_str(&indent);
            text.push_str(statement);
            text.push_str(eol);
        }
        (line, text)
    } else {
        let empty = block_is_empty(cst, block);
        let mut text = String::new();
        for (index, statement) in statements.iter().enumerate() {
            if index == 0 && empty {
                text.push(' ');
            } else {
                text.push_str("; ");
            }
            text.push_str(statement);
        }
        (trim_spaces_before(source, close), text)
    }
}

/// One new `view` block, laid out at the top level (§14.5's second row).
pub(super) fn render_view(view: &NewView, eol: &str) -> String {
    let mut out = String::new();
    out.push_str("view ");
    out.push_str(&view.name);
    if !view.methods.is_empty() {
        out.push(' ');
        out.push_str(&view.methods.join(", "));
    }
    out.push(' ');
    let patterns: Vec<String> = view
        .patterns
        .iter()
        .map(|pattern| format!("\"{}\"", escape_string(pattern)))
        .collect();
    out.push_str(&patterns.join(", "));
    out.push_str(" {");
    out.push_str(eol);
    for target in &view.grants {
        out.push_str("    ");
        out.push_str(&store_head(target.store.as_deref()));
        out.push_str(" {");
        out.push_str(eol);
        for statement in table_statements(&target.tables) {
            out.push_str("        ");
            out.push_str(&statement);
            out.push_str(eol);
        }
        for query in &target.queries {
            out.push_str("        ");
            out.push_str(&query_statement(query));
            out.push_str(eol);
        }
        out.push_str("    }");
        out.push_str(eol);
    }
    out.push('}');
    out.push_str(eol);
    out
}

/// The table and function directives of one merged scope, in file order
/// (§13.1): `functions a, b`, then `select`, `insert`, `update`, `delete`.
///
/// One line per operation, tables in name order, columns in name order, so a
/// second run over the same model writes the same bytes.
fn table_statements(tables: &TableGrants) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if !tables.functions().next().is_none() {
        let names: Vec<String> = tables.functions().map(str::to_owned).collect();
        out.push(format!("functions {}", names.join(", ")));
    }
    let mut selects: Vec<String> = Vec::new();
    let mut inserts: Vec<String> = Vec::new();
    let mut updates: Vec<String> = Vec::new();
    let mut deletes: Vec<String> = Vec::new();
    for (table, grant) in tables.tables() {
        for (slot, target) in [
            (&grant.select, &mut selects),
            (&grant.insert, &mut inserts),
            (&grant.update, &mut updates),
        ] {
            if let Some(columns) = slot {
                target.push(columns_spelling(table, columns));
            }
        }
        if grant.delete {
            deletes.push(table.clone());
        }
    }
    for (keyword, entries) in [
        ("select", selects),
        ("insert", inserts),
        ("update", updates),
        ("delete", deletes),
    ] {
        if !entries.is_empty() {
            out.push(format!("{keyword} {}", entries.join(", ")));
        }
    }
    out
}

/// One table's spelling inside a `select`/`insert`/`update` line: a bare name
/// for every column, else `name(a, b)`.
fn columns_spelling(table: &str, columns: &Columns) -> String {
    match columns {
        Columns::All => table.to_owned(),
        Columns::List(names) => {
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            format!("{table}({})", names.join(", "))
        }
    }
}

/// The splice that rewrites one store block's table and function directives
/// (§14.5's `ProposedGrant` scope row, §13.1's spellings).
///
/// The block's `select`/`insert`/`update`/`delete`/`functions` statements are
/// replaced by the merged scope; `query` lines, `transactions` and every
/// comment stay where the author put them. Rewriting rather than appending is
/// what keeps P4 honest — a second `select products` line in one block is a
/// duplicate directive, not a union — and an operation with nothing merged is
/// written where an earlier statement of that operation stood, so the block
/// never gains an empty line it did not have.
pub(super) fn table_splice(
    cst: &Cst,
    source: &str,
    patch: &Patch,
    eol: &str,
) -> Result<Option<Vec<Splice>>, EditError> {
    if patch.tables.is_empty() {
        return Ok(None);
    }
    let view = view_node(cst, &patch.view).ok_or(EditError::Verification {
        section: "the views",
    })?;
    let Some(grant) = cst
        .grants(view)
        .find(|grant| same_store(grant_store(cst, *grant), patch.store.as_deref()))
    else {
        return Err(EditError::Verification {
            section: "the grant blocks",
        });
    };
    let block = cst
        .first_of_kind(grant, NodeKind::GrantBlock)
        .ok_or_else(|| EditError::UnrestrictedGrant {
            route: patch.view.clone(),
            proxy: patch
                .store
                .clone()
                .unwrap_or_else(|| DEFAULT_STORE.to_owned()),
        })?;
    let statements = table_statements(&patch.tables);
    let spans = directive_spans(cst, block)?;
    if spans.is_empty() {
        // A block with no table or function directive: the merged ones go where
        // a `query` bonus block would, i.e. just above the closing `}`.
        let close = block_close(cst, block)?;
        if source
            .get(line_start(source, close)..close)
            .is_some_and(|prefix| prefix.trim().is_empty())
        {
            let indent = format!("{}    ", indent_of(source, line_start(source, close)));
            let mut text = String::new();
            for statement in &statements {
                text.push_str(&indent);
                text.push_str(statement);
                text.push_str(eol);
            }
            return Ok(Some(vec![Splice::insert(line_start(source, close), text)]));
        }
        // A one-line block: extend it in place, `;` between statements.
        let mut text = String::new();
        for (index, statement) in statements.iter().enumerate() {
            if index == 0 && block_is_empty(cst, block) {
                text.push(' ');
            } else {
                text.push_str("; ");
            }
            text.push_str(statement);
        }
        return Ok(Some(vec![Splice::insert(
            trim_spaces_before(source, close),
            text,
        )]));
    }

    // Every existing directive is replaced by the merged set at the first one's
    // position; the rest are removed with their line when that line holds
    // nothing else, so the author's blank lines stay where they are.
    let first = spans.first().copied().ok_or(EditError::Verification {
        section: "the grant blocks",
    })?;
    let indent = indent_of(source, line_start(source, first.0));
    let mut text = String::new();
    for statement in &statements {
        text.push_str(indent);
        text.push_str(statement);
        text.push_str(eol);
    }
    let mut splices: Vec<Splice> = vec![statement_splice(source, first, &text)];
    for (start, end) in spans.iter().skip(1) {
        splices.push(statement_splice(source, (*start, *end), ""));
    }
    Ok(Some(splices))
}
