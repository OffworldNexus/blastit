//! Non-fatal warnings: the findings validation returns beside an accepted manifest.

use std::collections::BTreeSet;

use crate::error::ManifestWarning;
use crate::model::{Manifest, ProxyName};

use blastit_ingress::BodyCodec;

/// The non-fatal findings: a trait attached nowhere, a store nobody grants, an
/// unrestricted view, a `raw` body, `egress any`, and a front controller no view
/// forwards to.
pub(super) fn warnings(manifest: &Manifest) -> Vec<ManifestWarning> {
    let mut warnings = Vec::new();

    let mut attached: BTreeSet<&str> = manifest
        .global_groups()
        .iter()
        .map(String::as_str)
        .collect();
    for route in manifest.routes() {
        attached.extend(route.groups().iter().map(String::as_str));
    }
    for group in manifest.groups().keys() {
        if !attached.contains(group.as_str()) {
            warnings.push(ManifestWarning::UnattachedGroup {
                group: group.clone(),
            });
        }
    }

    let mut granted: BTreeSet<&ProxyName> = BTreeSet::new();
    for route in manifest.routes() {
        granted.extend(route.grants().keys());
    }
    for group in manifest.groups().values() {
        granted.extend(group.grants().keys());
    }
    for proxy in manifest.proxies().keys() {
        if !granted.contains(proxy) {
            warnings.push(ManifestWarning::UngrantedProxy {
                proxy: proxy.clone(),
            });
        }
    }

    // One warning per (route, proxy) that may run anything at all, in route
    // order and then proxy order, so a boot reports the same list every time.
    for route in manifest.routes() {
        for (proxy, grant) in route.grants() {
            if grant
                .as_postgresql()
                .is_some_and(|grant| grant.is_unrestricted())
            {
                warnings.push(ManifestWarning::UnrestrictedRoute {
                    route: route.name().to_string(),
                    proxy: proxy.clone(),
                });
            }
        }
    }

    // The two route-level opt-outs, each in route order: a `raw` body reaches
    // the app unvalidated, and `egress = true` opens any address and port.
    for route in manifest.routes() {
        if route
            .ingress()
            .is_some_and(|ingress| ingress.body == BodyCodec::Raw)
        {
            warnings.push(ManifestWarning::RawIngress {
                route: route.name().to_string(),
            });
        }
    }
    for route in manifest.routes() {
        if route.egress() {
            warnings.push(ManifestWarning::EgressRoute {
                route: route.name().to_string(),
            });
        }
    }

    // §12.2/§9.5: a front controller no view forwards to serves nothing. A
    // warning, not an error, so a static mount and a `libphp` entry can ship
    // together before the catch-all view is written; the reminder is the point.
    if let Some(php) = manifest.php()
        && manifest.routes().is_empty()
    {
        warnings.push(ManifestWarning::EntrypointNotReached {
            entry: php.entry.clone(),
        });
    }

    warnings
}
