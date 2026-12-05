//! Helpers the sqlpolicy suites share.

use blastit_sqlpolicy::{Columns, TableGrant, TableGrants};

/// A grant naming one table with the given `select` columns.
pub fn select_grant(table: &str, select: Columns) -> TableGrants {
    TableGrants::new(
        [(
            table.to_string(),
            TableGrant {
                select: Some(select),
                ..TableGrant::default()
            },
        )],
        [],
    )
}
