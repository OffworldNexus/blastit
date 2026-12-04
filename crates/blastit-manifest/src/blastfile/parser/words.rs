//! Keyword and name classification: which words are methods, names and keywords, and which token starts a production.

use crate::blastfile::tokens::TokenKind;

/// True for a `Word` the grammar reads as a `Method`: its first byte is `A`–`Z`
/// (§4.2, §6.3). Everything else is a keyword or a name.
pub(super) fn is_method_word(word: &str) -> bool {
    word.as_bytes()
        .first()
        .is_some_and(|byte| byte.is_ascii_uppercase())
}

/// True for a name the grammar accepts: `[a-z0-9][a-z0-9_-]*` (§6.7).
pub(super) fn is_name(word: &str) -> bool {
    let mut bytes = word.bytes();
    match bytes.next() {
        Some(first) if first.is_ascii_lowercase() || first.is_ascii_digit() => {}
        _ => return false,
    }
    bytes.all(|byte| {
        byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_' || byte == b'-'
    })
}

/// True for a word the grammar uses as a directive somewhere (§6.1's closed
/// keyword set, plus `regex`, which §6.3 reserves in a pattern list).
///
/// A word outside this set cannot start a directive in any block, so inside a
/// view block it can only be a method attempt — and §6.3 refuses a lower-case
/// method with its own sentence rather than §6.7's "not a directive here".
/// Every keyword of the language is listed, the `body` codecs and the two
/// `store_grant`/`egress` sub-tokens included: `view v { json }` is a directive
/// in the wrong place (§6.7 row 3), not a lower-case method.
pub(super) fn is_keyword(word: &str) -> bool {
    matches!(
        word,
        "app"
            | "entrypoint"
            | "postgres"
            | "trait"
            | "view"
            | "static"
            | "python"
            | "php"
            | "preload"
            | "host"
            | "port"
            | "user"
            | "password"
            | "database"
            | "sslmode"
            | "ca_cert"
            | "url"
            | "body"
            | "use"
            | "egress"
            | "prefork"
            | "root"
            | "index"
            | "fallback"
            | "immutable"
            | "transactions"
            | "functions"
            | "select"
            | "insert"
            | "update"
            | "delete"
            | "query"
            | "regex"
            | "workers"
            | "unrestricted"
            | "any"
            | "json"
            | "form"
            | "none"
            | "raw"
            | "unvalidated"
    )
}

/// True for a word that is a directive of a *block* — a view, a `static` block
/// or an endpoint — rather than a top-level section (§6.7 row 3).
///
/// At the top level such a word is "not a directive here", not "not a keyword":
/// `root "public"` outside a mount is a misplaced directive, and the sentence
/// says which sections the file does take.
pub(super) fn is_block_directive(word: &str) -> bool {
    matches!(
        word,
        "body" | "use" | "egress" | "prefork" | "root" | "index" | "fallback" | "immutable"
    )
}

/// True when the next token starts a `Word` item.
pub(super) fn starts_word(kind: TokenKind, _word: Option<&str>) -> bool {
    kind == TokenKind::Word
}

/// True when the next token starts a `Str` item.
pub(super) fn starts_string(kind: TokenKind, _word: Option<&str>) -> bool {
    kind == TokenKind::Str
}

/// True when the next token starts a `Method` item.
pub(super) fn starts_method(kind: TokenKind, word: Option<&str>) -> bool {
    kind == TokenKind::Word && word.is_some_and(is_method_word)
}

/// True when the next token starts a `pattern` item (§6.2).
pub(super) fn starts_pattern(kind: TokenKind, word: Option<&str>) -> bool {
    kind == TokenKind::Str || (kind == TokenKind::Word && word == Some("regex"))
}
