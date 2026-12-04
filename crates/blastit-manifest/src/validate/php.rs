//! PHP checks: the front controller, its workers and the declarations a PHP route may not carry.

use crate::error::{Location, ManifestError, quoted};
use crate::model::{Manifest, PhpPolicy, Route};

use super::*;

/// The `[route.php]` blocks: the block's rules and the declarations that can
/// never reach the front controller (`ADR-0010` §2; the shape rules of the
/// retired key's §4.1, transferred verbatim).
///
/// Existence, symlinks and readability are not checked here: an explicit probe
/// owns those, so a manifest still validates on a machine that has
/// not produced `public/` yet. There is no `listen` key to check — the
/// transport is a `socketpair` blastit owns.
pub(super) fn check_php(manifest: &Manifest, errors: &mut Vec<ManifestError>) {
    for (index, route) in manifest.routes().iter().enumerate() {
        let Some(policy) = route.php() else {
            continue;
        };
        let location = Location::Route {
            index,
            name: route.name().to_string(),
        };
        let root = route
            .static_policy()
            .map(|static_policy| static_policy.root.as_str());
        check_php_entry(&location, policy, root, errors);
        check_php_workers(&location, policy, errors);
        check_php_declarations(route, &location, errors);
    }
}

/// `entry` is a relative `.php` path that stays in the manifest's directory, and
/// beneath `[route.static] root` when the route declares both (`ADR-0010` §2).
///
/// Whether it exists, is a regular file and is readable by the route uid is the
/// probe's: its `OutsideRoot`/`Missing`/… map onto this variant with the same
/// rule phrases, so one message reads the same at parse time and at boot. The
/// root comparison is by whole path segment, not by string prefix: `publicity/`
/// is not beneath `public/`.
pub(super) fn check_php_entry(
    location: &Location,
    policy: &PhpPolicy,
    root: Option<&str>,
    errors: &mut Vec<ManifestError>,
) {
    let entry = policy.entry.as_str();
    let rule = if entry.is_empty() || entry.starts_with('/') {
        Some(RELATIVE_PATH.to_string())
    } else if entry.contains('\\') {
        Some(NO_BACKSLASH.to_string())
    } else if has_parent_segment(entry) {
        Some(NO_PARENT_SEGMENT.to_string())
    } else if has_control_byte(entry) {
        Some(NO_CONTROL_BYTE.to_string())
    } else if !entry.to_ascii_lowercase().ends_with(".php") {
        Some(MUST_END_IN_PHP.to_string())
    } else if let Some(root) = root
        && !entry_is_under_root(entry, root)
    {
        Some(format!("must be under static root {}", quoted(root)))
    } else {
        None
    };
    if let Some(rule) = rule {
        errors.push(ManifestError::PhpEntryInvalid {
            location: location.clone(),
            entry: policy.entry.clone(),
            rule,
        });
    }
}

/// True when `entry` names a file beneath `root`, compared by whole segments.
///
/// Both are already known to be relative paths without `..`; `root` may be `.`
/// (the manifest's own directory), and empty or `.` segments add nothing.
fn entry_is_under_root(entry: &str, root: &str) -> bool {
    let root = path_segments(root);
    let entry = path_segments(entry);
    root.len() < entry.len() && entry[..root.len()] == root[..]
}

/// The segments of a `/`-separated relative path, without empty or `.` ones.
fn path_segments(value: &str) -> Vec<&str> {
    value
        .split('/')
        .filter(|segment| !segment.is_empty() && *segment != ".")
        .collect()
}

/// An explicit `workers` cap is the route's ceiling, from `1` to `64`
/// (`ADR-0010` §2).
///
/// Absent is not a rule violation: blastit derives the value from its
/// concurrency budget, and `workers` may only lower it.
fn check_php_workers(location: &Location, policy: &PhpPolicy, errors: &mut Vec<ManifestError>) {
    let Some(workers) = policy.workers else {
        return;
    };
    let why = if workers == 0 {
        Some(AT_LEAST_ONE)
    } else if workers > MAX_WORKERS {
        Some(AT_MOST_WORKERS)
    } else {
        None
    };
    if let Some(why) = why {
        errors.push(ManifestError::PhpWorkersInvalid {
            location: location.clone(),
            workers,
            why,
        });
    }
}

/// A PHP route may not declare a form that never reaches a worker
/// (`ADR-0010` §2): a `fallback "<file>"` answers every miss itself, and
/// `CONNECT`/`TRACE` are the two methods a front controller cannot serve.
///
/// The sentence names the declaration as a `Blastfile` writes it — `fallback
/// "<file>"`, never the retired `spa` key that directive replaced (§9.3).
fn check_php_declarations(route: &Route, location: &Location, errors: &mut Vec<ManifestError>) {
    let mut dead = |key: String, why: String| {
        errors.push(ManifestError::PhpDeadDeclaration {
            location: location.clone(),
            key,
            why,
        });
    };
    if let Some(fallback) = route
        .static_policy()
        .and_then(|policy| policy.fallback.as_deref())
    {
        dead(
            format!("fallback {fallback:?}"),
            format!("fallback {fallback:?} never reaches the front controller"),
        );
    }
    if let Some(methods) = route.methods() {
        if methods.iter().any(|method| method == "CONNECT") {
            dead(
                "CONNECT".to_string(),
                CONNECT_CANNOT_REACH_WORKER.to_string(),
            );
        }
        if methods.iter().any(|method| method == "TRACE") {
            dead("TRACE".to_string(), TRACE_CANNOT_REACH_WORKER.to_string());
        }
    }
}

/// A value holding a C0 control byte, NUL included (`R2`, `R3`, `R5`).
pub(super) fn has_control_byte(value: &str) -> bool {
    value.bytes().any(|byte| byte < 0x20)
}
/// A `/`-separated value with a `..` segment of its own.
pub(super) fn has_parent_segment(value: &str) -> bool {
    value.split('/').any(|segment| segment == "..")
}
