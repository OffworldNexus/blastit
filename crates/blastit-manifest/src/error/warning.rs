//! `ManifestWarning`: the non-fatal findings validation reports beside an accepted manifest.

use super::*;
use crate::model::ProxyName;

/// Something suspicious that does not stop the server from starting (§6).
///
/// Every sentence names the `Blastfile` node a developer edits — a `trait`, a
/// `view` or a `store` (§13.2) — never the retired file's `group`/`route`/
/// `proxy`, and `error.rs` (not `validate.rs`) is where they live because each
/// one is this enum's `thiserror` attribute. The triggers and the emission order
/// are `validate::warnings`' and did not change.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ManifestWarning {
    /// A `view` that no process serves, because `entrypoint vite` serves the built folder at `/`
    /// in production (`#543`): the mount answers its paths and the view never starts.
    #[error(
        "view {} is not served: entrypoint vite serves the built folder {} at /",
        quoted(.view),
        quoted(.folder)
    )]
    ViewNotServed {
        /// The view's name, as the Blastfile writes it.
        view: String,
        /// The folder the built output is served from, as the `entrypoint vite` line writes it.
        folder: String,
    },
    /// A `trait` that no view `use`s and no global `groups` entry references:
    /// it grants nothing (§11.3).
    #[error(
        "trait {} is attached to no view and no global traits: it grants nothing",
        quoted(.group)
    )]
    UnattachedGroup {
        /// The trait's name (the model still calls the section a group).
        group: String,
    },
    /// A store that no view and no trait grants: it is declared, but nothing
    /// may use it, so its variables never reach the app (§13.2).
    #[error(
        "store {} has no grant in any view or trait: it is unusable",
        quoted(.proxy)
    )]
    UngrantedProxy {
        /// The store's name (the model still calls it a proxy).
        proxy: ProxyName,
    },
    /// A view that may run any statement on one store (§13.1,
    /// `postgres [name] unrestricted`). Reported once per (view, store), at
    /// boot, so the grant is never invisible in the logs.
    #[error(
        "view {} may run any statement on store {} (unrestricted)",
        quoted(.route),
        quoted(.proxy)
    )]
    UnrestrictedRoute {
        /// The view's name (the model still calls it a route).
        route: String,
        /// The store the view is unrestricted on.
        proxy: ProxyName,
    },
    /// A view that declares `body raw`: the request body reaches the app
    /// exactly as the client sent it (`R11`, §10.1).
    ///
    /// `raw` is the loud opt-out, so a boot says so once per view: every other
    /// codec decodes, validates and re-encodes the body before the app sees it.
    #[error("view {}: body raw passes the request body through unvalidated", quoted(.route))]
    RawIngress {
        /// The view's name.
        route: String,
    },
    /// A view that declares `egress any`: it may open any outbound address and
    /// port, cloud metadata included (`R11`, §12.4).
    #[error("view {}: egress any opens any outbound address and port", quoted(.route))]
    EgressRoute {
        /// The view's name.
        route: String,
    },
    /// An `entrypoint php` that no view forwards to (§12.2, `R30`).
    ///
    /// A warning, never an error: a static mount and a front controller can
    /// ship together before the catch-all view is written, and this is the
    /// reminder. The entry is a relative `.php` path the boot already accepted.
    #[error(
        "entrypoint php {} is reached by no view: declare a `view` that forwards to it",
        quoted(.entry)
    )]
    EntrypointNotReached {
        /// The front controller the file names.
        entry: String,
    },
}
