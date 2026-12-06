//! `packaging/languages.tsv` for the suites, read the one way Rust reads it
//! (ADR-0019 point 2, `MB.67`).
//!
//! The parser is `packaging/languages.rs.inc`, included here once, with the one
//! `include_str!` of the TSV. A suite's freshness gate compares what its
//! `build.rs` emitted against these rows, so each version is declared in one file.

include!("../../../packaging/languages.rs.inc");

/// The declaration, read at compile time.
const TSV: &str = include_str!("../../../packaging/languages.tsv");

/// The rows of `language`, newest first (see `rows_of` in the included fragment).
///
/// Panics, naming the problem, if the TSV does not parse.
pub fn rows(language: &str) -> Vec<Row> {
    let all = parse(TSV)
        .unwrap_or_else(|problems| panic!("packaging/languages.tsv does not parse: {problems}"));
    rows_of(&all, language).into_iter().cloned().collect()
}

/// The versions of `language` as one sentence in ascending order, after `prefix`:
/// `PHP 8.3, 8.4 and 8.5`. This is the sentence a runtime's `supported` text must
/// equal.
pub fn declared_sentence(prefix: &str, language: &str) -> String {
    let declared = rows(language);
    let versions: Vec<&str> = declared.iter().map(|row| row.version.as_str()).collect();
    sentence(prefix, &ascending(&versions))
}
