//! CST → `Manifest`: the v1 capability map of §7, and the `body`, trait,
//! entrypoint and grant rules of §10–§13.
//!
//! One pass, in §7.3's order: `app`/`entrypoint`, then stores, then traits
//! (resolved against the stores built a step earlier, so a trait may be written
//! before its store), then views, then mounts, then the routes' header lines.
//! `validate` runs afterwards, in the caller, so every whole-file rule keeps its
//! one home.
//!
//! The tree is read through `syntax`'s typed accessors — there is no second
//! AST (§4.2, §6.4) — and the values come from `tokens`' two decoders, so the
//! one escape table and the one pattern compiler are shared with the parser.
//!
//! Three things this module deliberately does **not** do:
//!
//! * it never reads the environment: `$DB_HOST` becomes the string `"DB_HOST"`
//!   and whether that variable exists is `blastit-env`'s answer at boot (§7.4,
//!   §17.2, R20);
//! * it never writes a per-view `static` or `php` block, because Blastfile has
//!   no spelling for either — a `view` lowers to a route with both absent
//!   (§7.1, §12.3);
//! * it never attaches a group globally: `global_groups` is always empty, and a
//!   view that wants a trait's grants writes `use <trait>` (§7.1, `ADR-0012`).

use std::collections::BTreeMap;

use blastit_sqlpolicy::Columns;

use super::parser::line_starts;
use super::pattern::normalise_methods;
use super::syntax::{Cst, NodeId};
use super::tokens::{TokenKind, str_value};
use crate::error::{ManifestError, Position};
use crate::model::{Grant, Group, Manifest, Proxy, ProxyName, Route, StaticMount, UnresolvedGrant};
mod grants;
mod sections;
mod statics;
mod views;

/// The name the unnamed `postgres $DATABASE_URL` takes (§7.3, §7.4).
///
/// It is public because `blastit check`'s `--json` payload names the store
/// block by its Blastfile spelling (§13.3): the unnamed block is this store and
/// is written without a name.
pub const DEFAULT_STORE: &str = "db";

/// The file a mount answers a directory with unless it says otherwise (§9.1).
const DEFAULT_INDEX: &str = "index.html";

// The rules a mount's `root` and `index` break (§9.1). They are `validate`'s
// phrases, word for word, so a developer reads one sentence whichever section
// the mistake is in: `check_static_root`/`check_static_index` check the same two
// values on a route's own block, and a `Blastfile` mount has no route. Moving
// these two checks into `validate::check_mounts` (which already takes a
// `Location`) is the follow-up that deletes this copy.
const RELATIVE_PATH: &str = "must be a relative path";
const NO_PARENT_SEGMENT: &str = "must not contain ..";
const NO_BACKSLASH: &str = "must not contain \\";
const NO_CONTROL_BYTE: &str = "must not contain a control byte";
const ONE_OR_MORE_SEGMENTS: &str = "must be one or more segments";
const NO_DOTFILE_SEGMENT: &str = "must not contain a dotfile segment";
const MUST_END_IN_PHP: &str = "must end in .php";
const MUST_END_IN_MODULE: &str = "must end in .mjs, .js or .cjs";

/// Lowers one parsed tree into the `Manifest` the rest of blastit reads (§7.3).
///
/// `source` is the text the tree was built from; it is used for the `line:col`
/// index only, because every value comes from the tree's own tokens.
pub(crate) fn lower(cst: &Cst, source: &str) -> Result<Manifest, crate::error::ManifestErrors> {
    Lowering::new(cst, source).run().map_err(Into::into)
}

/// One lowering: the tree, the position index, and the four lists being built.
struct Lowering<'a> {
    /// The tree being read.
    cst: &'a Cst,
    /// The source the tree spans, for `line:col` (§18).
    text: &'a str,
    /// The byte offset of the start of every line, so a position is a binary
    /// search rather than a scan (`LESSONS.md`).
    line_starts: Vec<u32>,
    /// Step 2's store declarations, by name.
    proxies: BTreeMap<ProxyName, Proxy>,
    /// Step 3's traits, by name.
    groups: BTreeMap<String, Group>,
    /// Step 4's routes, in file order — which is matching order.
    routes: Vec<Route>,
    /// Step 6's `view` header line per route.
    route_lines: Vec<u32>,
    /// Step 5's mounts, in file order.
    mounts: Vec<StaticMount>,
    /// Grants that named a store nothing declares, for `validate` to report.
    unresolved: Vec<UnresolvedGrant>,
}

/// What one `view` contributes to every route it lowers to (§7.3, §10.3).
struct RouteParts {
    /// The view's name, shared by all of its routes.
    name: String,
    /// The view's index in file order, which is its sandbox.
    sandbox: u32,
    /// The line of the `view` header, which every route of the view carries.
    line: u32,
    /// The traits the view `use`s, in written order, deduplicated.
    groups: Vec<String>,
    /// Whether the view writes `egress any`.
    egress: bool,
    /// Whether the view writes `prefork`.
    prefork: bool,
    /// The view's inline grants, by store.
    grants: BTreeMap<ProxyName, Grant>,
}

/// Which grant clause of a `grant_block` the walk is inside (§13.1).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Clause {
    /// No clause yet: the block's first token, or just after a `transactions`.
    None,
    /// `functions …`
    Functions,
    /// `select …`
    Select,
    /// `insert …`
    Insert,
    /// `update …`
    Update,
    /// `delete …`
    Delete,
    /// `query …`
    Query,
}

impl<'a> Lowering<'a> {
    /// A lowering over one tree.
    fn new(cst: &'a Cst, source: &'a str) -> Self {
        Self {
            cst,
            text: source,
            line_starts: line_starts(source),
            proxies: BTreeMap::new(),
            groups: BTreeMap::new(),
            routes: Vec::new(),
            route_lines: Vec::new(),
            mounts: Vec::new(),
            unresolved: Vec::new(),
        }
    }

    /// §7.3's seven steps, in order.
    fn run(mut self) -> Result<Manifest, ManifestError> {
        // 1. `app`/`entrypoint` → `name`, `app`, `preload`, `php`.
        let name = self.app()?;
        let (app, preload, php, node) = self.entrypoint()?;
        // 2. stores → `proxies`.
        self.stores()?;
        // 3. traits → `groups`, resolved against step 2.
        self.traits()?;
        // 4. views → `routes`.
        self.views()?;
        // 5. statics → `mounts`.
        self.statics()?;
        // 6. `route_lines` was filled beside step 4.
        Ok(Manifest::assemble(
            1,
            // 7.1's dropped row: a global attach has no keyword, so a lowered
            // manifest never carries one.
            Vec::new(),
            self.proxies,
            self.groups,
            self.routes,
            self.unresolved,
        )
        .with_app(app)
        .with_name(name)
        .with_preload(preload)
        .with_php(php)
        .with_node(node)
        .with_mounts(self.mounts)
        .with_route_lines(self.route_lines))
    }

    // ---- positions ------------------------------------------------------

    /// The 1-based position of a byte offset, `col` counted in `char`s (§18).
    fn position_of(&self, offset: u32) -> Position {
        let end = (offset as usize).min(self.text.len());
        let line = self
            .line_starts
            .partition_point(|start| *start as usize <= end)
            .max(1);
        let start = self
            .line_starts
            .get(line.saturating_sub(1))
            .copied()
            .unwrap_or(0);
        let col = self
            .text
            .get(start as usize..end)
            .map_or(1, |tail| tail.chars().count() as u32 + 1);
        Position::at(line as u32, col)
    }

    /// The position of a node's first token.
    fn position(&self, node: NodeId) -> Position {
        self.cst
            .first_token(node)
            .and_then(|token| self.cst.token_span(token))
            .map_or(Position::NONE, |span| self.position_of(span.start))
    }

    /// The line a node starts on.
    fn line(&self, node: NodeId) -> u32 {
        self.position(node).line()
    }

    /// The position of one token.
    fn token_position(&self, token: super::syntax::TokenId) -> Position {
        self.cst
            .token_span(token)
            .map_or(Position::NONE, |span| self.position_of(span.start))
    }

    /// A refusal for a tree shape the parser cannot produce.
    ///
    /// The grammar guarantees every slot this module reads, so this is a
    /// broken invariant rather than a document mistake — but it is still a
    /// refusal, never a panic (§18).
    fn broken(&self, node: NodeId, expected: &'static str) -> ManifestError {
        ManifestError::Unexpected {
            at: self.position(node),
            expected,
            found: "the end of the section".to_owned(),
        }
    }

    // ---- values ---------------------------------------------------------

    /// The first `"…"` string directly under `node`, decoded (§5.1).
    fn string(&self, node: NodeId) -> Result<String, ManifestError> {
        self.cst
            .strings(node)
            .next()
            .map(str_value)
            .ok_or_else(|| self.broken(node, "a `\"…\"` string"))
    }

    /// The first `$IDENT` directly under `node`, without its `$` (§7.4).
    ///
    /// The name is the value: this never reads the environment (§17.2).
    fn variable(&self, node: NodeId) -> Result<String, ManifestError> {
        self.cst
            .envs(node)
            .next()
            .map(str::to_owned)
            .ok_or_else(|| self.broken(node, "a `$IDENT`"))
    }

    /// The `Method` words directly under `node`, with their positions (§8.4).
    fn methods(&self, node: NodeId) -> Result<Option<Vec<String>>, ManifestError> {
        let mut written: Vec<(&str, Position)> = Vec::new();
        for token in self.cst.child_tokens(node) {
            if !matches!(self.cst.token_kind(token), Some(TokenKind::Word)) {
                continue;
            }
            written.push((self.cst.token_text(token), self.token_position(token)));
        }
        normalise_methods(&written)
    }

    /// The compiled fragment of every `pattern` directly under `node` (§8.1).
    fn patterns(&self, node: NodeId) -> Result<Vec<String>, ManifestError> {
        let mut fragments = Vec::new();
        for pattern in self.cst.patterns(node) {
            let compiled = self
                .cst
                .pattern(pattern)
                .ok_or_else(|| self.broken(pattern, "a compiled pattern"))?;
            fragments.push(compiled.fragment().to_owned());
        }
        Ok(fragments)
    }
}

/// The union of two column grants: `"*"` absorbs a list (§13.1).
///
/// `blastit-sqlpolicy`'s own union is private to that crate, and a `select`
/// written twice for one table in one block must not drop the first list.
fn merge_columns(existing: Option<Columns>, other: Columns) -> Columns {
    match (existing, other) {
        (Some(Columns::All), _) | (_, Columns::All) => Columns::All,
        (Some(Columns::List(mut left)), Columns::List(right)) => {
            left.extend(right);
            Columns::List(left)
        }
        (None, other) => other,
    }
}

/// The decoded→source map of a `"…"` string (§13.4.5).
///
/// `str_value`'s four escapes — `\"`, `\\`, `\n`, `\t` — all cost two source
/// characters for one decoded character, so the decoded character index of each
/// is the whole map an inner offset needs; the `'…'` spelling has no escapes
/// and gets an empty one. The indices are pushed in increasing order, which is
/// what lets [`crate::QuerySite::position_at`] read them with one cursor.
///
/// A backslash before any other character is not an escape the lexer will hand
/// over — it is [`crate::ManifestError::InvalidEscape`], refused before
/// lowering — so the map never has to describe `str_value`'s two-character
/// fallback.
fn escape_indices(text: &str) -> Vec<u32> {
    let Some(body) = text
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
    else {
        return Vec::new();
    };
    let mut escapes = Vec::new();
    let mut decoded: u32 = 0;
    let mut characters = body.chars();
    while let Some(character) = characters.next() {
        if character == '\\' && characters.next().is_some() {
            escapes.push(decoded);
        }
        decoded = decoded.saturating_add(1);
    }
    escapes
}

/// The first rule a mount's `root` breaks, or `None` (§9.1).
fn root_rule(root: &str) -> Option<&'static str> {
    if root.is_empty() || root.starts_with('/') {
        Some(RELATIVE_PATH)
    } else if root.contains('\\') {
        Some(NO_BACKSLASH)
    } else if root.split('/').any(|segment| segment == "..") {
        Some(NO_PARENT_SEGMENT)
    } else if root.bytes().any(|byte| byte < 0x20) {
        Some(NO_CONTROL_BYTE)
    } else {
        None
    }
}

/// A `/`-separated segment that starts with `.` and is not exactly `.` (§9.1).
///
/// The definition is the design's: `.` is allowed (it names the root), `..` is
/// refused above, and everything else that starts with `.` is a dotfile.
fn is_dotfile_segment(segment: &str) -> bool {
    segment.starts_with('.') && segment != "."
}

/// The first rule a mount's `index` breaks, or `None` (§9.1).
fn index_rule(index: &str) -> Option<&'static str> {
    if index.starts_with('/') {
        Some(RELATIVE_PATH)
    } else if index.is_empty() || index.split('/').any(|segment| segment.is_empty()) {
        Some(ONE_OR_MORE_SEGMENTS)
    } else if index.split('/').any(|segment| segment == "..") {
        Some(NO_PARENT_SEGMENT)
    } else if index.split('/').any(is_dotfile_segment) {
        Some(NO_DOTFILE_SEGMENT)
    } else if index.contains('\\') {
        Some(NO_BACKSLASH)
    } else if index.bytes().any(|byte| byte < 0x20) {
        Some(NO_CONTROL_BYTE)
    } else {
        None
    }
}
