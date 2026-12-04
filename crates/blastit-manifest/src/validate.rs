//! Validation of a parsed manifest: everything that needs the whole document
//! (§6).

use crate::error::{Location, ManifestError, ManifestErrors, ManifestWarning};
use crate::model::Manifest;

use blastit_ingress::BodyCodec;

/// The fixed rules a `[route.static]` value can break (`R2`, `R3`, `R5`).
///
/// The design pins these phrases so a boot message reads the same everywhere
mod grants;
mod mounts;
mod php;
mod routes;
mod static_site;
mod warnings;
use grants::*;
use mounts::*;
use php::*;
use routes::*;
use static_site::*;
use warnings::*;

/// and no test depends on the wording of an operating-system error.
const RELATIVE_PATH: &str = "must be a relative path";
const NO_PARENT_SEGMENT: &str = "must not contain ..";
const NO_BACKSLASH: &str = "must not contain \\";
const NO_CONTROL_BYTE: &str = "must not contain a control byte";
const ONE_OR_MORE_SEGMENTS: &str = "must be one or more segments";
const NO_DOTFILE_SEGMENT: &str = "must not contain a dotfile segment";

/// The fixed rules a `static "<prefix>"` mount's prefix can break (§9.1).
///
/// The prefix is a URL prefix, not a filesystem path, so it carries the one
/// rule a path does not: it is `/`-anchored and has no trailing `/` (unless it
/// is `"/"`), and a query, a fragment or an escape is refused because a request
/// path never carries one.
const MOUNT_ANCHORED: &str = "must start with /";
const MOUNT_NO_TRAILING_SLASH: &str = "must not end with /";
const MOUNT_NO_EMPTY_SEGMENT: &str = "must not contain an empty segment";
const MOUNT_NO_QUERY: &str = "must not contain ?";
const MOUNT_NO_FRAGMENT: &str = "must not contain #";
const MOUNT_NO_ESCAPE: &str = "must not contain %";

/// The fixed rules a `[route.php]` value can break (`ADR-0010` §2; the shape
/// rules of §4.1 transferred verbatim from the retired key).
const MUST_END_IN_PHP: &str = "must end in .php";
const AT_LEAST_ONE: &str = "must be at least 1";
const AT_MOST_WORKERS: &str = "at most 64";

/// Why a `[route.php]` declaration can never run (`ADR-0010` §2).
///
/// A `fallback "<file>"` answers every miss itself, and `CONNECT`/`TRACE` are
/// the two methods a front controller cannot serve.
const CONNECT_CANNOT_REACH_WORKER: &str = "CONNECT cannot reach a PHP worker";
const TRACE_CANNOT_REACH_WORKER: &str = "TRACE cannot reach a PHP worker";

/// The largest `[route.php]` `workers` cap (`ADR-0010` §2).
///
/// A grammar bound, not the deployment's: a value above the route's per-view
/// budget is a separate boot check that has a `Config` (and so is not
/// `validate`'s, which must keep parsing on a machine with no deployment).
const MAX_WORKERS: u32 = 64;

/// Validates a manifest and collects its warnings.
pub(crate) fn validate(
    manifest: &Manifest,
    base: u32,
) -> Result<Vec<ManifestWarning>, ManifestErrors> {
    let mut errors = Vec::new();
    check_app(manifest, &mut errors);
    check_groups(manifest, &mut errors);
    check_grants(manifest, &mut errors);
    check_unrestricted(manifest, &mut errors);
    check_table_grants(manifest, &mut errors);
    check_queries(manifest, &mut errors);
    check_routes(manifest, &mut errors);
    check_static(manifest, &mut errors);
    check_mounts(manifest, &mut errors);
    check_php(manifest, &mut errors);
    check_uids(manifest, base, &mut errors);

    if errors.is_empty() {
        Ok(warnings(manifest))
    } else {
        Err(ManifestErrors::from(errors))
    }
}

/// The top-level `app` has to be a `module:attribute` callable (`R7`).
///
/// A colon is the one rule every caller agrees on — `BLASTIT_APP` is checked
/// the same way — and it is the mistake worth naming: Django's dotted
/// `myshop.wsgi.application` looks right and imports as a module path, which
/// fails much later and much less clearly.
fn check_app(manifest: &Manifest, errors: &mut Vec<ManifestError>) {
    let Some(app) = manifest.app() else {
        return;
    };
    if !app.contains(':') {
        errors.push(ManifestError::InvalidApp {
            app: app.to_string(),
        });
    }
}

/// Every referenced group must exist.
fn check_groups(manifest: &Manifest, errors: &mut Vec<ManifestError>) {
    for group in manifest.global_groups() {
        if !manifest.groups().contains_key(group) {
            errors.push(ManifestError::UnknownGroup {
                location: Location::Global,
                group: group.clone(),
            });
        }
    }
    for (index, route) in manifest.routes().iter().enumerate() {
        for group in route.groups() {
            if !manifest.groups().contains_key(group) {
                errors.push(ManifestError::UnknownGroup {
                    location: Location::Route {
                        index,
                        name: route.name().to_string(),
                    },
                    group: group.clone(),
                });
            }
        }
    }
}

impl Manifest {
    /// The production path's refusal sentences (`ADR-0011`), one per view that
    /// declares `body raw` without `unvalidated`, in route order.
    ///
    /// `raw` is the one ingress declaration the runtime does not gate: the bytes
    /// reach the application's own parser unchanged (`blastit_ingress::
    /// plan_body`'s `StreamPassthrough`). The acknowledgement in the view is
    /// therefore the whole of the decision, and on the production path an
    /// unacknowledged one is a **boot refusal** rather than the warning it used
    /// to be — the boot names the view and the node before a listener exists
    /// (§10.2). `blastit dev` keeps the warning
    /// (`ManifestWarning::RawIngress`, emitted from `warnings`) because it is
    /// the local simulation, and `blastit check` keeps the `raw_ingress` finding
    /// so CI reports the same rule before anyone deploys.
    ///
    /// Acknowledged views contribute nothing, so an empty result is the gate
    /// being open — the caller refuses on `!is_empty()`, never on the text.
    pub fn raw_ingress_refusals(&self) -> Vec<String> {
        self.routes()
            .iter()
            .filter_map(|route| {
                let policy = route.ingress()?;
                (policy.body == BodyCodec::Raw && !policy.allow_raw).then(|| {
                    format!(
                        "view \"{}\": body raw hands the request body to the application \
                         unvalidated, and the production path refuses it without the \
                         acknowledgement; write `body raw unvalidated` in that view, or declare \
                         the codec it takes (json, form, none)",
                        route.name()
                    )
                })
            })
            .collect()
    }
}
