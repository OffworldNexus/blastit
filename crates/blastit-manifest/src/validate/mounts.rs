//! Mount checks: each `static` mount's prefix and its fallback.

use std::collections::{BTreeMap, btree_map::Entry};

use crate::error::{Location, ManifestError};
use crate::model::{Manifest, StaticPolicy};

use super::*;

/// The top-level `static "<prefix>"` mounts (§9.1): the four keys' rules, the
/// prefix's shape and its uniqueness (§9.1, §9.4).
///
/// `root`, `index` and `immutable` are checked **per mount**, because that is
/// the declaration they belong to; the sentence names the mount. A mount the
/// retired reader lowered from a `[route.static]` block carries the identical
/// policy that block's route already had checked, so it is skipped here and one
/// mistake is still reported once. Nothing touches the filesystem: a mount has
/// to validate on a machine that has not run the build yet.
pub(super) fn check_mounts(manifest: &Manifest, errors: &mut Vec<ManifestError>) {
    let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
    // The retired reader lowers each `[route.static]` block to a route *and* a
    // mount at the URL root, so the two carry one identical policy. The route
    // walk above already checked that one; checking it again here would report
    // one mistake twice under two subjects. A `Blastfile` has no route-level
    // policy at all, so every mount it declares is this function's (§9.1,
    // §9.4).
    let bridged = |policy: &StaticPolicy| {
        manifest
            .routes()
            .iter()
            .any(|route| route.static_policy() == Some(policy))
    };
    for (index, mount) in manifest.mounts().iter().enumerate() {
        let location = Location::Mount {
            index,
            prefix: mount.prefix.clone(),
        };
        if !bridged(&mount.policy) {
            check_static_root(&location, &mount.policy, errors);
            check_static_index(&location, &mount.policy, errors);
        }
        if let Some(rule) = mount_prefix_rule(&mount.prefix) {
            errors.push(ManifestError::StaticMountPrefixInvalid {
                location: location.clone(),
                rule,
            });
        }
        // A `fallback` that is the `index` is the retired reader's lowering of
        // its flag, and that name is already checked on the route's own block:
        // one mistake is reported once. Every other name is this check's.
        if let Some(fallback) = mount.policy.fallback.as_deref()
            && fallback != mount.policy.index
            && let Some(rule) = fallback_rule(fallback)
        {
            errors.push(ManifestError::StaticFallbackInvalid {
                location: location.clone(),
                fallback: fallback.to_string(),
                rule,
            });
        }
        match seen.entry(mount.prefix.as_str()) {
            Entry::Vacant(slot) => {
                slot.insert(index);
            }
            Entry::Occupied(first) => errors.push(ManifestError::DuplicateMount {
                prefix: mount.prefix.clone(),
                first: *first.get(),
                second: index,
            }),
        }
    }
}

/// The first rule a mount prefix breaks, or `None` (§9.1).
///
/// A prefix is a URL prefix, not a filesystem path: `/`-anchored, no trailing
/// `/` unless it is `"/"`, no `..` and no empty segment, and no byte a request
/// path cannot carry. A dotfile segment is **allowed** — `/.well-known` is a
/// real prefix — because dotfiles stay refused by the resolver, on the request
/// path (§9.2).
fn mount_prefix_rule(prefix: &str) -> Option<&'static str> {
    if !prefix.starts_with('/') {
        return Some(MOUNT_ANCHORED);
    }
    if prefix != "/" && prefix.ends_with('/') {
        return Some(MOUNT_NO_TRAILING_SLASH);
    }
    let rest = prefix.strip_prefix('/').unwrap_or(prefix);
    if rest.is_empty() {
        return None;
    }
    if rest.split('/').any(|segment| segment.is_empty()) {
        Some(MOUNT_NO_EMPTY_SEGMENT)
    } else if has_parent_segment(prefix) {
        Some(NO_PARENT_SEGMENT)
    } else if prefix.contains('\\') {
        Some(NO_BACKSLASH)
    } else if has_control_byte(prefix) {
        Some(NO_CONTROL_BYTE)
    } else if prefix.contains('?') {
        Some(MOUNT_NO_QUERY)
    } else if prefix.contains('#') {
        Some(MOUNT_NO_FRAGMENT)
    } else if prefix.contains('%') {
        Some(MOUNT_NO_ESCAPE)
    } else {
        None
    }
}

/// The first rule a mount's `fallback` breaks, or `None` (§9.1, §9.3).
///
/// The fallback is a file name below `root` that answers a request the
/// request-path check never sees, so a dotfile segment is refused here: with
/// `root "."`, `fallback ".env"` would answer every `GET` miss with the
/// environment file. `root` itself may be `.` or a dot-directory — the author
/// chose that directory, and the resolver still checks the request path.
fn fallback_rule(fallback: &str) -> Option<&'static str> {
    if fallback.starts_with('/') {
        Some(RELATIVE_PATH)
    } else if fallback.is_empty() || fallback.split('/').any(|segment| segment.is_empty()) {
        Some(ONE_OR_MORE_SEGMENTS)
    } else if has_parent_segment(fallback) {
        Some(NO_PARENT_SEGMENT)
    } else if fallback.split('/').any(is_dotfile_segment) {
        Some(NO_DOTFILE_SEGMENT)
    } else if fallback.contains('\\') {
        Some(NO_BACKSLASH)
    } else if has_control_byte(fallback) {
        Some(NO_CONTROL_BYTE)
    } else {
        None
    }
}

/// A `/`-separated segment that starts with `.` and is not exactly `.` (§9.1).
pub(super) fn is_dotfile_segment(segment: &str) -> bool {
    segment.starts_with('.') && segment != "."
}
