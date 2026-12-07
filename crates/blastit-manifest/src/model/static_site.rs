//! Static mounts and the PHP front controller: the `static` policy a mount serves under.

use std::io;

use regex::Regex;

use crate::blastfile::{compile_pattern_text, compile_regex_text};
use crate::error::Position;
use crate::routing::compile_pattern as compile_anchored;

/// What one `static` block's `immutable` directive names (`R5`, §9.4).
///
/// Three shapes, and the grammar of each is the one a `view` pattern already
/// has (§8.1): bare `immutable` is [`Self::All`], `immutable <pattern>[,
/// <pattern>…]` is [`Self::Patterns`], and a mount with no `immutable` is
/// [`Self::None`]. There is no fourth spelling and no second matcher: every
/// pattern was compiled by `blastfile::pattern` and anchored by
/// `routing::compile_pattern` when the mount was lowered.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum StaticImmutable {
    /// No `immutable` directive: every answer revalidates.
    #[default]
    None,
    /// Bare `immutable`: every **exact file** the mount serves is cached for a
    /// year (§9.4).
    ///
    /// A directory `index` and a `fallback` answer are still `no-cache`
    /// (§4.5, `S3`): the responder asks [`StaticImmutable::matches`] about an
    /// exact-file answer only. It is a value of its own rather than a `"/*"`
    /// pattern so the responder can tell the author's promise — "every name in
    /// this tree changes with its bytes" — from a written catch-all.
    All,
    /// `immutable <pattern>[, …]`: the compiled patterns, in written order.
    Patterns(Vec<StaticPattern>),
}

impl StaticImmutable {
    /// The compiled patterns, in written order: empty for `None` and `All`.
    pub fn patterns(&self) -> &[StaticPattern] {
        match self {
            Self::Patterns(patterns) => patterns,
            Self::None | Self::All => &[],
        }
    }

    /// Whether an **exact-file** answer whose path is `url_path` is cached for
    /// a year (`R5`, §9.4).
    ///
    /// `url_path` is the path the client asked for, mount prefix included
    /// (`StaticFile::url_path`), never the root-relative remainder. The match is
    /// one anchored comparison: the program was compiled when the mount was
    /// lowered, so a request never compiles a pattern.
    pub fn matches(&self, url_path: &str) -> bool {
        match self {
            Self::None => false,
            Self::All => true,
            Self::Patterns(patterns) => patterns.iter().any(|pattern| pattern.matches(url_path)),
        }
    }
}

/// Which spelling a pattern was written in (§8.1).
///
/// It is recorded rather than re-derived from the text because the two
/// spellings share a compiled form but not a text meaning: `regex '/assets/*'`
/// is `/assets` followed by zero or more `/`, which is not what the quoted
/// grammar's trailing `/*` means. Matching is the compiled program either way;
/// equality ([`StaticPattern`]) and a surface that shows a pattern read this.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Spelling {
    /// `"/assets/*"`: the compiled grammar (escaped literals, `{…}`, trailing `/*`).
    Quoted,
    /// `regex '…'`: the expression verbatim, the escape hatch.
    Regex,
}

/// One `immutable` pattern: the text as written, the spelling it was written
/// in, and the anchored matcher the one compiler built (§8.1).
///
/// Equality is `(text, spelling)`: a quoted `"/a/*"` and `regex '/a/*'` share a
/// compiled form but not a meaning — `*` is a tail crossing `/` in one and a
/// repeat of the previous atom in the other — so they cache different paths and
/// must not compare equal, or a manifest comparison would accept a spelling flip
/// that changes behaviour. A compiled program has no meaningful structural
/// equality, so it is never compared.
#[derive(Clone, Debug)]
pub struct StaticPattern {
    /// The pattern's value, decoded for `"…"` and verbatim for `'…'`.
    text: String,
    /// The spelling the author wrote (§8.1).
    spelling: Spelling,
    /// `^(?:…)$` over the fragment `pattern.rs` emitted, built once.
    matcher: Regex,
}

impl StaticPattern {
    /// Compiles one quoted pattern — the same scan, caps and refusals a `view`
    /// pattern gets (`/`-anchored, `*` only at the end after a `/`, `{name}`,
    /// `{name:int}`, `{name:uuid}`, at most 4096 bytes).
    ///
    /// `None` for a pattern the compiler refuses. A `Blastfile` never reaches
    /// this answer: the parser compiles the same text first and refuses it with
    /// the sentence and `line:col`; this is the constructor for a policy built
    /// by hand (tests, the retired reader).
    pub fn quoted(pattern: &str) -> Option<Self> {
        let compiled = compile_pattern_text(pattern, Position::NONE).ok()?;
        Self::from_fragment(
            compiled.text().to_owned(),
            compiled.fragment(),
            Spelling::Quoted,
        )
    }

    /// Compiles one `regex '…'` pattern: the expression kept verbatim and
    /// compiled as written (§8.1).
    ///
    /// `None` when the `regex` crate refuses it, or it is over the cap.
    pub fn regex(expression: &str) -> Option<Self> {
        let compiled = compile_regex_text(expression, Position::NONE).ok()?;
        Self::from_fragment(
            compiled.text().to_owned(),
            compiled.fragment(),
            Spelling::Regex,
        )
    }

    /// A pattern from its text, its spelling and the anchored matcher the
    /// caller compiled.
    pub(crate) fn new(text: String, spelling: Spelling, matcher: Regex) -> Self {
        Self {
            text,
            spelling,
            matcher,
        }
    }

    /// A pattern from the text and the fragment the one compiler emitted.
    ///
    /// `quoted`/`regex` build a policy by hand; `lower` compiles the fragment it
    /// already has, so the anchor is compiled once and a request never pays for
    /// it.
    pub(crate) fn from_fragment(text: String, fragment: &str, spelling: Spelling) -> Option<Self> {
        let matcher = compile_anchored(fragment).ok()?;
        Some(Self::new(text, spelling, matcher))
    }

    /// The pattern as written.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// True for `regex '…'`, false for a quoted pattern (§8.1).
    ///
    /// It is recorded because the two spellings share a compiled form but not a
    /// text one: a consumer that shows, edits or equality-compares a pattern
    /// must not read `regex '/assets/*'` with the quoted grammar's meaning.
    /// Matching never consults it — [`StaticPattern::matches`] is the compiled
    /// program, so both spellings are matched by the one matcher.
    pub fn is_regex(&self) -> bool {
        self.spelling == Spelling::Regex
    }

    /// Whether the pattern matches the whole of `url_path` (§8.1).
    pub fn matches(&self, url_path: &str) -> bool {
        self.matcher.is_match(url_path)
    }
}

impl PartialEq for StaticPattern {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text && self.spelling == other.spelling
    }
}

impl Eq for StaticPattern {}

/// What a `static` mount serves: its directory, index, fallback and cache
/// patterns (`R1`–`R5`).
///
/// The values are kept exactly as written. Their syntax is checked by
/// [`Manifest::validate`](crate::Manifest::validate), and whether the directory exists by
/// [`Manifest::check_static_roots`](crate::Manifest::check_static_roots) — never by validation, because a manifest
/// has to parse on a machine that has not run the build yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StaticPolicy {
    /// The directory served, relative to the directory holding the `Blastfile`.
    pub root: String,
    /// The file a directory answers with, relative to `root`. `index.html`
    /// unless the manifest says otherwise.
    pub index: String,
    /// The file that answers a request no file and no view answered, relative
    /// to `root` (§9.3), or `None` when such a request is a `404`.
    ///
    /// It is a different file from [`StaticPolicy::index`]: a deep link may be
    /// answered by a shell that is not the directory's index.
    pub fallback: Option<String>,
    /// The files that never change: bare `immutable` caches every exact file
    /// the mount serves, a pattern list caches the exact files it matches, and
    /// no directive caches none (`R5`, §9.4).
    pub immutable: StaticImmutable,
}

/// A top-level `static "<prefix>"` mount: one URL prefix answered from one
/// directory (§9.1).
///
/// A mount is not a route: it owns no uid, starts no process and declares no
/// methods. The scheduler answers a matching request from
/// [`StaticMount::policy`] and only then consults the view table (§9.2), so a
/// mount can never shadow a view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StaticMount {
    /// The URL prefix, exactly as written: `"/"`, or a `/`-anchored path with
    /// no trailing `/` (§9.1).
    ///
    /// It is a URL prefix, not a filesystem path: the directory served is
    /// [`StaticPolicy::root`], relative to the manifest's own directory.
    pub prefix: String,
    /// What the mount serves: the directory, its index and its cache patterns.
    pub policy: StaticPolicy,
}

/// The `entrypoint php` front controller the embedded PHP workers run
/// (`ADR-0010` §2).
///
/// PHP runs embedded in blastit's own unprivileged `view` workers: the host's
/// NTS `libphp.so` is `dlopen`ed inside the worker, so there is no pool, no
/// `listen` and no socket a manifest could name (`ADR-0010` §2 pins `entry` and
/// the optional `workers` cap).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhpPolicy {
    /// The front controller, relative to the manifest's own directory.
    pub entry: String,
    /// An optional **cap** on the route's derived concurrency, or `None` to let
    /// blastit use the route's per-view budget unchanged.
    ///
    /// Downward only: an explicit value can lower the ceiling the deployment
    /// allows, never raise the deployment's admission ceiling. The derivation is
    /// the scheduler's, not the manifest's — an absent value is "use the
    /// budget", not a default this crate invents.
    pub workers: Option<u32>,
}

/// The `entrypoint node` handler a Node view runs (`ADR-0018` §5).
///
/// The file is relative to the manifest's own directory and is never built by
/// blastit: production and `check` refuse a stale or missing build before any
/// listener binds (`ADR-0018` §6). The spelling is checked here, in the parser's
/// lowering, so a path that escapes the directory is refused at parse time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodePolicy {
    /// The built module, exactly as written: `dist/server/handler.mjs`.
    pub entry: String,
}

/// The `entrypoint vite` spelling: Vite's config and the production target.
///
/// `config` is the Vite config file, relative to the Blastfile's folder and
/// exactly as written; the folder it sits in is Vite's root. `None` means no
/// path was written and Vite's own config lookup runs in the Blastfile's
/// folder. `target` is the production target, exactly as written: a built
/// server file (`.mjs`, `.js`, `.cjs`) or a folder of built static files.
/// The grammar writes a `target` only after a `config`, so `target` is `Some`
/// only when `config` is.
///
/// Both spellings are checked at parse time, in the lowering, and blastit never
/// runs Vite itself: stage 0 interprets the two paths.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VitePolicy {
    /// The Vite config file as written, or `None` for Vite's own lookup.
    pub config: Option<String>,
    /// The production target as written, or `None` when none was named.
    pub target: Option<String>,
}

/// The fixed reason for a root that is a file: the design pins the phrases so a
/// test never depends on `strerror` (`R2`).
pub(super) const NOT_A_DIRECTORY: &str = "not a directory";

/// The fixed reason for a root the filesystem refuses (`R2`).
///
/// The three documented kinds are named exactly; anything else (a symlink loop,
/// a broken mount) is still reported without `strerror`, because the message is
/// part of the boot contract and must read the same on every host.
pub(super) fn root_reason(error: &io::Error) -> &'static str {
    match error.kind() {
        io::ErrorKind::NotFound => "no such file or directory",
        io::ErrorKind::NotADirectory => NOT_A_DIRECTORY,
        io::ErrorKind::PermissionDenied => "permission denied",
        _ => "cannot be read",
    }
}
