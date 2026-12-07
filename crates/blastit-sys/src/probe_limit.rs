//! The boot probe's limit and the one refusal that names it (`ADR-0010` §3,
//! `ADR-0018` point 5). The PHP probe, the Node probe and the Python load probe
//! (`blastit dev`'s check of a saved app) all wait under the same limit,
//! `BLASTIT_PROBE_TIMEOUT_MS`, read once at stage 0 and handed to stage 1; the
//! sentence that names it is written here, so every probe words it alike.

use std::time::Duration;

/// The probe's limit when `BLASTIT_PROBE_TIMEOUT_MS` is unset: 120 s, for a loaded
/// host that starts a PHP, Node or Python app slowly. Stage 0 defaults to it, and the
/// refusal quotes it, so the number is written once.
pub const PROBE_TIMEOUT_DEFAULT: Duration = Duration::from_millis(120_000);

/// The refusal for a boot probe that did not finish loading within `limit`. `app`
/// names the kind of app that was loading, such as "PHP app", "Node app" or "Python
/// app".
#[must_use]
pub fn not_loaded_refusal(app: &str, limit: Duration) -> String {
    format!(
        "the {app} did not finish loading within {} ms (set by BLASTIT_PROBE_TIMEOUT_MS, in \
         milliseconds; {} by default), so it was stopped; raise BLASTIT_PROBE_TIMEOUT_MS if \
         this app needs longer to start",
        limit.as_millis(),
        PROBE_TIMEOUT_DEFAULT.as_millis()
    )
}
