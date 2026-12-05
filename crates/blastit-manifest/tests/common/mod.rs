//! Helpers the manifest suites share: lower a `Blastfile` through the one
//! parser, read back the refusal it produces, and find one view's grant.

// Each suite uses a subset of these helpers: `blastfile_endpoints` never reads a
// grant, so `dead_code` is allowed for the module.
#![allow(dead_code)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use blastit_manifest::{Grant, Manifest, PgGrant, ProxyName, Route, UidLayout};

/// The uid base every suite lowers its `Blastfile`s with: the product default.
pub const BASE: u32 = UidLayout::DEFAULT_BASE;

/// The lowered manifest of `source`, through the non-validating entry point.
pub fn lowered(source: &str) -> Manifest {
    Manifest::from_blastfile_str(source).unwrap_or_else(|error| panic!("{source}\n{error}"))
}

/// The one refusal `source` produces, rendered as the developer sees it.
pub fn refusal(source: &str) -> String {
    Manifest::from_blastfile_str(source)
        .expect_err("the document is refused")
        .errors()
        .first()
        .map(ToString::to_string)
        .unwrap_or_else(|| "no error".to_owned())
}

/// The view of `manifest` named `name`, if it has one.
pub fn route<'a>(manifest: &'a Manifest, name: &str) -> Option<&'a Route> {
    manifest.routes().iter().find(|route| route.name() == name)
}

/// One view's lowered grant on one store.
pub fn grant<'a>(manifest: &'a Manifest, view: &str, store: &str) -> &'a PgGrant {
    route(manifest, view)
        .and_then(|route| route.grant(&ProxyName::from(store)))
        .and_then(Grant::as_postgresql)
        .unwrap_or_else(|| panic!("view {view} has a postgres grant on {store}"))
}
