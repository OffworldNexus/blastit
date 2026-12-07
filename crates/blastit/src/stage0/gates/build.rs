//! The prebuilt entry's freshness (`ADR-0018` §6).
//!
//! Stage 0 never builds and never loads Vite. It refuses a missing entry, or one
//! older than its sources, and names the build to run. The lockfile picks the
//! package manager, `package.json` `scripts.build` is the command, and nothing
//! here reads an override.
//!
//! The messages carry no `blastit` head: the printer that refuses owns it
//! (`refuse_text` for a boot, `blastit check:` for `check`).

use std::collections::BTreeSet;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Each lockfile, the package manager it belongs to, and that manager's build
/// command (`ADR-0018` §6). `bun.lock` and `bun.lockb` are the same manager.
const LOCKFILES: [(&str, &str); 5] = [
    ("pnpm-lock.yaml", "pnpm run build"),
    ("yarn.lock", "yarn build"),
    ("bun.lock", "bun run build"),
    ("bun.lockb", "bun run build"),
    ("package-lock.json", "npm run build"),
];

/// The Vite configurations a Node build depends on.
const VITE_CONFIGS: [&str; 6] = [
    "vite.config.js",
    "vite.config.mjs",
    "vite.config.cjs",
    "vite.config.ts",
    "vite.config.mts",
    "vite.config.cts",
];

/// Refuses a missing `entry`, an entry that is not a regular file, or one whose
/// `st_mtime` is older than the newest of `package.json`, the lockfiles,
/// `vite.config.*` or `src/**`. Whichever of those exist are the sources: a
/// dist-only deploy is checked for existence only.
pub(super) fn check(dir: &Path, entry: &str) -> Result<(), String> {
    let meta = match std::fs::metadata(dir.join(entry)) {
        Ok(meta) => meta,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Err(format!("{entry} is missing; {}", remedy(dir)));
        }
        Err(error) => return Err(format!("{entry} cannot be read: {error}")),
    };
    if !meta.is_file() {
        return Err(format!(
            "{entry} is not a file; the entry is the built module"
        ));
    }
    let built = meta
        .modified()
        .map_err(|error| format!("{entry} cannot be read: {error}"))?;
    if let Some((source, time)) = newest_source(dir)?
        && time > built
    {
        return Err(format!("{entry} is older than {source}; {}", remedy(dir)));
    }
    Ok(())
}

/// The newest file the build depends on, named relative to `dir`, or `None`
/// when there are none. A `src` tree that cannot be read is an error, because a
/// freshness answer computed without it would be a guess.
fn newest_source(dir: &Path) -> Result<Option<(String, SystemTime)>, String> {
    let mut files: Vec<PathBuf> = Vec::new();
    let mut names: Vec<&str> = vec!["package.json", "index.html"];
    names.extend(LOCKFILES.iter().map(|(name, _)| *name));
    names.extend(VITE_CONFIGS);
    for name in names {
        let path = dir.join(name);
        if std::fs::metadata(&path).is_ok_and(|meta| meta.is_file()) {
            files.push(path);
        }
    }
    // `public/` is copied into the build, so a change there makes the build stale too.
    let mut seen = BTreeSet::new();
    for tree in ["src", "public"] {
        let root = dir.join(tree);
        match std::fs::metadata(&root) {
            Ok(meta) if meta.is_dir() => walk(dir, &root, &mut files, &mut seen)?,
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(unreadable(dir, &root, &error)),
        }
    }
    Ok(files
        .into_iter()
        .filter_map(|path| {
            let time = std::fs::metadata(&path).ok()?.modified().ok()?;
            Some((path, time))
        })
        .max_by_key(|(_, time)| *time)
        .map(|(path, time)| (shown(dir, &path), time)))
}

/// Every regular file under `path`, following symlinks. A directory is entered
/// once, so a loop of links ends, and a dangling link is not a source.
fn walk(
    root: &Path,
    path: &Path,
    out: &mut Vec<PathBuf>,
    seen: &mut BTreeSet<PathBuf>,
) -> Result<(), String> {
    let canonical = std::fs::canonicalize(path).map_err(|error| unreadable(root, path, &error))?;
    if !seen.insert(canonical) {
        return Ok(());
    }
    let entries = std::fs::read_dir(path).map_err(|error| unreadable(root, path, &error))?;
    for entry in entries {
        let child = entry
            .map_err(|error| unreadable(root, path, &error))?
            .path();
        let meta = match std::fs::metadata(&child) {
            Ok(meta) => meta,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(unreadable(root, &child, &error)),
        };
        if meta.is_dir() {
            walk(root, &child, out, seen)?;
        } else if meta.is_file() {
            out.push(child);
        }
    }
    Ok(())
}

/// The sentence for a path the freshness check cannot read, named relative to
/// the Blastfile's directory.
fn unreadable(root: &Path, path: &Path, error: &io::Error) -> String {
    format!(
        "{} cannot be read ({error}), so blastit cannot tell whether the build is fresh",
        shown(root, path)
    )
}

/// `path` relative to `dir`, as it is written in a refusal.
fn shown(dir: &Path, path: &Path) -> String {
    path.strip_prefix(dir).unwrap_or(path).display().to_string()
}

/// The step the refusal tells the operator to take: the build command when the
/// build can be named, otherwise the one piece to add.
fn remedy(dir: &Path) -> String {
    match build_command(dir) {
        Ok(command) => format!("run {command} first"),
        Err(reason) => reason,
    }
}

/// The build command, from the one lockfile beside the Blastfile and the
/// `scripts.build` of `package.json`, or the piece that is missing or in conflict.
fn build_command(dir: &Path) -> Result<&'static str, String> {
    let found: Vec<(&str, &str)> = LOCKFILES
        .iter()
        .copied()
        .filter(|(name, _)| dir.join(name).is_file())
        .collect();
    let Some(&(_, command)) = found.first() else {
        return Err(if dir.join("package.json").is_file() {
            "add the lockfile your package manager writes (pnpm-lock.yaml, yarn.lock, bun.lock \
             or package-lock.json) beside the Blastfile, so blastit can name the build"
                .to_string()
        } else {
            "add a package.json beside the Blastfile with a scripts.build that builds the entry"
                .to_string()
        });
    };
    let commands: BTreeSet<&str> = found.iter().map(|(_, command)| *command).collect();
    if commands.len() > 1 {
        let names: Vec<&str> = found.iter().map(|(name, _)| *name).collect();
        return Err(format!(
            "{} disagree on the build command: keep one lockfile beside the Blastfile",
            names.join(" and ")
        ));
    }
    let package = std::fs::read_to_string(dir.join("package.json")).map_err(|_| {
        "add a package.json beside the Blastfile with a scripts.build that builds the entry"
            .to_string()
    })?;
    let json: serde_json::Value = serde_json::from_str(&package)
        .map_err(|_| "package.json is not valid JSON: fix it, then run the build".to_string())?;
    if json
        .pointer("/scripts/build")
        .and_then(serde_json::Value::as_str)
        .is_none()
    {
        return Err(
            "package.json has no scripts.build: add the script that writes the entry".to_string(),
        );
    }
    Ok(command)
}
