//! Static site checks: the static root, index and declarations of a `static` policy.

use crate::error::{Location, ManifestError};
use crate::model::{Manifest, Route, StaticPolicy};

use blastit_ingress::{BodyCodec, IngressPolicy};

use super::*;

/// The `[route.static]` blocks: the four keys' rules and the declarations a
/// route that can never reach the app may not make (`R1`–`R5`).
///
/// Existence is not checked here: a documented manifest has to validate on a
/// machine that has not produced `public/` yet. [`Manifest::check_static_roots`]
/// is the explicit filesystem probe.
pub(super) fn check_static(manifest: &Manifest, errors: &mut Vec<ManifestError>) {
    for (index, route) in manifest.routes().iter().enumerate() {
        let Some(policy) = route.static_policy() else {
            continue;
        };
        let location = Location::Route {
            index,
            name: route.name().to_string(),
        };
        check_static_root(&location, policy, errors);
        check_static_index(&location, policy, errors);
        check_static_declarations(manifest, route, policy, location, errors);
    }
}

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

/// A static route that can never reach the app may not declare anything only
/// the app could run (`R4`).
///
/// A `fallback "<file>"` answers every miss itself, and a manifest without an
/// `app` has nothing to forward to. A `body` codec, a `prefork`, an inline grant
/// or an inline `use` on such a route is dead weight that reads like a
/// capability, so it is refused with the reason and the fix — naming the
/// directive as a `Blastfile` writes it. Groups inherited from a trait are not
/// re-checked: they are attached to the route, not declared by it.
fn check_static_declarations(
    manifest: &Manifest,
    route: &Route,
    policy: &StaticPolicy,
    location: Location,
    errors: &mut Vec<ManifestError>,
) {
    // A route with a front controller does reach an executor, so nothing on it
    // is dead; a `fallback` beside `entrypoint php` is refused by `check_php`
    // instead (the retired key kept both arms the same way).
    if route.php().is_some() {
        return;
    }
    let why = if let Some(fallback) = &policy.fallback {
        format!("fallback {fallback:?} never reaches the app")
    } else if manifest.app().is_none() {
        "the manifest declares no app".to_string()
    } else {
        return;
    };

    let mut dead = |key: String| {
        errors.push(ManifestError::StaticDeadDeclaration {
            location: location.clone(),
            key,
            why: why.clone(),
        });
    };
    if let Some(ingress) = route.ingress() {
        dead(body_directive(&ingress));
    }
    if route.prefork() {
        dead("prefork".to_string());
    }
    for store in route.grants().keys() {
        dead(store_block(store.as_str()));
    }
    if !route.groups().is_empty() {
        dead("use".to_string());
    }
}

/// The `body` directive an ingress policy is written as (§10.1), for a refusal
/// that names the declaration the operator has to delete.
pub(super) fn body_directive(policy: &IngressPolicy) -> String {
    let codec = match policy.body {
        BodyCodec::Json => "json",
        BodyCodec::Form => "form",
        BodyCodec::None => "none",
        BodyCodec::Raw => "raw",
    };
    if policy.body == BodyCodec::Raw && policy.allow_raw {
        format!("body {codec} unvalidated")
    } else {
        format!("body {codec}")
    }
}

/// The `postgres` block a grant on `store` is written in (§13.1): `postgres {
/// … }` for the unnamed store, `postgres <name> { … }` otherwise.
pub(super) fn store_block(store: &str) -> String {
    if store == crate::blastfile::DEFAULT_STORE {
        "postgres { … }".to_string()
    } else {
        format!("postgres {store} {{ … }}")
    }
}
