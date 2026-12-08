//! `blastit dev`'s live-reload policy: what is watched, and when one reload fires.
//!
//! The kernel watcher ([`blastit_sys::fanotify`]) knows nothing about views,
//! routes or the files an application loaded. This module is that policy
//! (`docs/design/dev-fanotify-reload.md` §4.4–§4.6, `ADR-0014`):
//!
//! * **The watched set** is the union of every source's loaded-file report —
//!   the `preload` phase's and every view worker's — plus the manifest. A file
//!   is watched because it was *loaded*, not because it lives under a root,
//!   which is what makes an editable package or template outside the working
//!   directory reload at all.
//! * **One unit.** Any change to a tracked path produces exactly one
//!   [`Effect::Reload`]; there is no route, no per-view selection and no
//!   dependency map (§6). The supervisor turns that into one `Ctl::Reload`.
//! * **The debounce** is a function of the observed `Instant` alone: 50 ms
//!   quiet, 250 ms hard maximum, 500 ms floor between two reloads. No `sleep`
//!   anywhere in this module decides a verdict.
//! * **Every failure is inert.** A missing kernel feature, a denied container
//!   profile, a filesystem without file handles or a watcher that dies mid-run
//!   becomes one [`Unavailable`] and "serve without reload"; there is no retry
//!   and no second watcher (§4.7).
//!
//! # What a path may be, and what may trigger
//!
//! A report may name a path under the skip list or a framework cache directory
//! — it is still in the union, because the app did load it — but such a path is
//! never marked and never triggers: cache writes are dropped before the union
//! lookup, so a reload can never be caused by its own re-import, and
//! `__pycache__` writes report nothing at all (§4.8, `S8`). Everything else in
//! the union is marked by its parent directory (or by itself, for a directory)
//! and any `FAN_CLOSE_WRITE|FAN_MOVED_TO|FAN_MOVED_FROM|FAN_CREATE|FAN_DELETE`
//! on it is a tracked change.
//!
//! # Seams
//!
//! Two, both injected: [`ReloadWatcher`] (the real implementation over
//! `blastit_sys::fanotify::Watcher`) and [`Clock`] (the real one).

mod cause;
mod config;
mod fix_watch;
mod hot;
mod reload;
mod report;
#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests;
mod watch;

pub use cause::{Facts, read_facts};
pub use config::{
    FLOOR, MAX_PATH_BYTES, MAX_PATHS, MAX_WAIT, PRELOAD_SOURCE, QUIET, ReloadConfig, is_cached,
    is_skipped,
};
pub use hot::{Notified, encode_hot_notice};
pub use reload::{Effect, MarkOutcome, Reload, Unavailable};
pub use report::{Class, Drop, EndId, Entry, Report, ReportTable, Source, report_socket};
pub use watch::{Clock, Fire, Policy, ReloadWatcher, SystemClock, open};
