//! The route table a boot runs with: one view slot per declared route, the
//! network egress each keeps (§7.3) and the identity its view child is forked
//! with.

use blastit_manifest::{Manifest, UidLayout};
use blastit_scheduler::routes_from_manifest;

use crate::dev_learn::Dev;

/// The view slots this boot runs, in scheduler order, and whether each may keep
/// `AF_INET`/`AF_INET6`.
pub(super) fn route_table(
    manifest: &Manifest,
    layout: &UidLayout,
    dev: Option<&Dev>,
    learn: bool,
    node_entryless: bool,
) -> (Vec<blastit_scheduler::RouteInfo>, Vec<bool>) {
    // `blastit dev` gives every role one identity — the caller's — so the uid
    // layout is not consulted at all: every `RouteInfo` names the same uid, and
    // the private directories are named by route index instead (`R19`, `R20`).
    // Under `dev --learn`, slot `0` is a dedicated unrouted-request fallback
    // view (`LEARN_FALLBACK_ROUTE`) that holds no pattern and so never matches,
    // while declared routes sit at `1..=N` so no declared route collides with
    // the scheduler's slot-0 fallback (`R26`, `R27`).
    let dev_uid = crate::dev_learn::euid();
    // Every declared route is built by the scheduler's one helper, which decides the
    // websocket setting (ADR-0018 point 8). The `--learn` fallback slot is not: it keeps
    // `upgrades` false, because an upgrade that matches nothing is answered `404`, never
    // handed to the fallback (`request_begin.rs`: "never the --learn fallback").
    // A Node view takes upgrades, and so does the `blastit dev` Vite view with no entry
    // (`node_entryless`, #520): the two are one runtime to the scheduler.
    let upgrades = manifest.node().is_some() || node_entryless;
    let routes: Vec<blastit_scheduler::RouteInfo> = match (&dev, learn) {
        (Some(_), true) => std::iter::once(blastit_scheduler::RouteInfo::new(
            crate::dev_learn::LEARN_FALLBACK_ROUTE,
            false,
            dev_uid,
        ))
        .chain(blastit_scheduler::routes_with_upgrades(
            manifest,
            |_| dev_uid,
            upgrades,
        ))
        .collect(),
        (Some(_), false) => {
            blastit_scheduler::routes_with_upgrades(manifest, |_| dev_uid, upgrades)
        }
        (None, _) => routes_from_manifest(manifest, layout),
    };
    // §7.3: a view may keep `AF_INET`/`AF_INET6` only when its route says so;
    // the `--learn` fallback slot (`0`) never gets network egress.
    let egress: Vec<bool> = if dev.is_some() && learn {
        std::iter::once(false)
            .chain(manifest.routes().iter().map(|route| route.egress()))
            .collect()
    } else {
        manifest
            .routes()
            .iter()
            .map(|route| route.egress())
            .collect()
    };
    (routes, egress)
}
