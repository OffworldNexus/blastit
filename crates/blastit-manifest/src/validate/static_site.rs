//! Static mount checks: the root and index of a `static` policy, and the rules
//! their values share with a mount's prefix and fallback.

use crate::error::{Location, ManifestError};
use crate::model::StaticPolicy;

use super::*;

/// `root` is a relative path that stays in the manifest's directory (`R2`).
///
/// An empty string is not a relative path either, so it shares the rule: the
/// two are the same mistake — a root that names no directory beneath the
/// manifest file.
pub(super) fn check_static_root(
    location: &Location,
    policy: &StaticPolicy,
    errors: &mut Vec<ManifestError>,
) {
    let root = policy.root.as_str();
    let rule = if root.is_empty() || root.starts_with('/') {
        Some(RELATIVE_PATH)
    } else if root.contains('\\') {
        Some(NO_BACKSLASH)
    } else if has_parent_segment(root) {
        Some(NO_PARENT_SEGMENT)
    } else if has_control_byte(root) {
        Some(NO_CONTROL_BYTE)
    } else {
        None
    };
    if let Some(rule) = rule {
        errors.push(ManifestError::StaticRootInvalid {
            location: location.clone(),
            root: policy.root.clone(),
            rule,
        });
    }
}

/// `index` is a non-empty relative path beneath `root`, and no part of it is a
/// dotfile (`R3`).
///
/// A dotfile segment is refused because the index answers every miss: an
/// `index = ".env"` would publish the manifest directory's dotfiles to the
/// world.
pub(super) fn check_static_index(
    location: &Location,
    policy: &StaticPolicy,
    errors: &mut Vec<ManifestError>,
) {
    let index = policy.index.as_str();
    let rule = if index.starts_with('/') {
        Some(RELATIVE_PATH)
    } else if index.is_empty() || index.split('/').any(|segment| segment.is_empty()) {
        Some(ONE_OR_MORE_SEGMENTS)
    } else if has_parent_segment(index) {
        Some(NO_PARENT_SEGMENT)
    } else if index.split('/').any(is_dotfile_segment) {
        Some(NO_DOTFILE_SEGMENT)
    } else if index.contains('\\') {
        Some(NO_BACKSLASH)
    } else if has_control_byte(index) {
        Some(NO_CONTROL_BYTE)
    } else {
        None
    };
    if let Some(rule) = rule {
        errors.push(ManifestError::StaticIndexInvalid {
            location: location.clone(),
            index: policy.index.clone(),
            rule,
        });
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
