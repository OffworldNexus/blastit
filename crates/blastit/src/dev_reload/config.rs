//! The live-reload policy's fixed configuration: the timing and cap constants,
//! the skip and cache directory lists, and the path classifiers that use them
//! (`docs/design/dev-fanotify-reload.md` §1.5, §4.5, §4.10).

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The `source` of the `preload` phase (§4.4).
///
/// It reports once, before the first view is forked; every other source is a
/// route index. The value is a self-check only — attribution is the descriptor
/// the datagram arrived on, never a field the sender chose.
pub const PRELOAD_SOURCE: u16 = 0xffff;

/// How long the window waits for a save burst to go quiet (§4.5).
pub const QUIET: Duration = Duration::from_millis(50);

/// The longest a stream of saves may postpone the reload (§4.5).
pub const MAX_WAIT: Duration = Duration::from_millis(250);

/// The least time between two reloads, whatever arrives (§4.5).
pub const FLOOR: Duration = Duration::from_millis(500);

/// The most tracked paths in the union (§4.10).
pub const MAX_PATHS: usize = 16_384;

/// The most directories this policy will ask to mark (§4.10).
///
/// A breach is the ladder's `ENOSPC` row: stop marking, keep the marks already
/// placed.
pub const MAX_MARKS: usize = 8_192;

/// The most bytes one tracked path may take (§4.10).
pub const MAX_PATH_BYTES: usize = 4096;

/// Directories that are never marked and never trigger (§1.5).
///
/// A path under one may still be *reported* — the app loaded it — but watching
/// VCS metadata, dependency trees or bytecode caches would only ever produce
/// reloads of files nothing serves.
pub const SKIP_DIRS: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    "node_modules",
    ".venv",
    "venv",
    "__pycache__",
    ".mypy_cache",
    ".pytest_cache",
    ".ruff_cache",
    ".tox",
    "target",
];

/// Framework cache directories, **relative to the app root** (§1.5).
///
/// These *are* marked — so the event exists — and every event under one is
/// dropped before the union lookup, so a cache write can never trigger the
/// reload that would rewrite it (§4.8).
pub const CACHE_DIRS: &[&str] = &["var/cache", "storage/framework/views"];

/// Cache directories matched by name anywhere: `dist` and `.next` are build
/// outputs wherever a framework puts them.
pub const CACHE_NAMES: &[&str] = &[".next", "dist"];

/// Everything the policy needs that is fixed at boot (§4.5).
#[derive(Debug, Clone)]
pub struct ReloadConfig {
    /// The app root: marked in addition to every tracked path's parent.
    pub root: PathBuf,
    /// `./Blastfile`, absolute: always in the union, class `Blastfile`.
    pub manifest: PathBuf,
    /// The filesystem type [`blastit_sys::fanotify::filesystem_type`] reported,
    /// or `"unknown"`.
    pub filesystem: String,
    /// The union's path cap (§4.10).
    pub max_paths: usize,
    /// The marks cap (§4.10).
    pub max_marks: usize,
}

impl ReloadConfig {
    /// The design's defaults: [`MAX_PATHS`], `MAX_MARKS`, and the filesystem
    /// the boot read.
    #[must_use]
    pub fn new(root: PathBuf, manifest: PathBuf, filesystem: String) -> Self {
        Self {
            root,
            manifest,
            filesystem,
            max_paths: MAX_PATHS,
            max_marks: MAX_MARKS,
        }
    }
}

/// The directories that are never the project's own, wherever they sit: an
/// environment or a repository's metadata. They are the only names read on a path
/// **outside** the app root (a monorepo sibling's `node_modules`, a `.venv` a module
/// lives in), so an ancestor named `dist` or `target` above the project never
/// switches a path off.
pub const ENVIRONMENT_DIRS: &[&str] = &[".git", "node_modules", ".venv", "venv", "__pycache__"];

/// Whether a path's components name one of `list`.
fn names_any(list: &[&str], mut components: std::path::Components<'_>) -> bool {
    components.any(|component| match component {
        std::path::Component::Normal(name) => list.iter().any(|item| OsStr::new(item) == name),
        _ => false,
    })
}

/// Whether `path` is under the skip list (§1.5).
///
/// Below the app root the whole `SKIP_DIRS` list applies, so a project's own
/// `target/` is skipped. An ancestor of the root is not read: a checkout at
/// `~/target/app` reloads. Outside the root only `ENVIRONMENT_DIRS` apply, so a
/// monorepo package's `dist/` is still watched.
#[must_use]
pub fn is_skipped(root: &Path, path: &Path) -> bool {
    match path.strip_prefix(root) {
        Ok(below) => names_any(SKIP_DIRS, below.components()),
        Err(_) => names_any(ENVIRONMENT_DIRS, path.components()),
    }
}

/// Whether `path` is under a framework cache directory (§1.5). The cache names
/// (`dist`, `.next`) and the cache paths are read below the app root, as
/// [`is_skipped`] reads the skip list: a path outside the root is never a cache.
#[must_use]
pub fn is_cached(path: &Path, root: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(root) else {
        return false;
    };
    if names_any(CACHE_NAMES, relative.components()) {
        return true;
    }
    CACHE_DIRS.iter().any(|cache| {
        let cache = Path::new(cache);
        relative == cache || relative.starts_with(cache)
    })
}
