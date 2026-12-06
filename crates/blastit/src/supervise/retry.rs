//! The abandoned reload cycle (§4.6 step 4): the one retry, and the saves a
//! drain received while it waited.
//!
//! A drain that a request keeps open is abandoned after [`CYCLE_GRACE`], and the
//! old topology keeps serving. The abandon then does two things:
//!
//! * the file **as it is at that moment** is applied once more by a retry: a
//!   fresh cycle that re-reads and re-validates the Blastfile and takes a new
//!   handoff and `since`. A retry that is abandoned too gives up: no third cycle
//!   starts, and the warning says that a save made during the wait was not
//!   applied and asks for a new save once the request has finished;
//! * the reloads and hot notices that arrived during the drain are replayed
//!   once. A Vite module-graph save is announced again as its `dev.reload`, and a
//!   loaded-module save is an all-views reload. A save that needs the cycle is
//!   applied by the retry, which re-imports every module, so the retry names it
//!   and its reason; a give-up has no retry to apply it.

use std::collections::BTreeSet;
use std::path::PathBuf;

use crate::dev_reload::{Effect, Fire, Source};

use super::Supervisor;
use super::cycle::{CYCLE_GRACE, Cycle};

/// The saves a drain received and did not apply (§4.6 step 4).
///
/// Reloads are kept in order. Hot notices are one union, so a drain that sees
/// many of them holds one entry for the Vite module-graph files it touched.
#[derive(Default)]
pub(super) struct Deferred {
    /// Every reload that arrived, oldest first.
    reloads: Vec<Fire>,
    /// Every hot notice that arrived, as one union.
    hot: Option<HotNotice>,
}

/// The union of the hot notices of one drain: the changed files and the sources
/// (views) that were told about them.
#[derive(Default)]
struct HotNotice {
    files: BTreeSet<PathBuf>,
    sources: BTreeSet<Source>,
}

impl<'a> Supervisor<'a> {
    /// Keeps a reload or hot notice that arrived while the cycle drains. Nothing
    /// else reaches it: only [`Effect::Reload`] and [`Effect::Hot`] are deferred.
    pub(super) fn defer(&mut self, effect: Effect) {
        let Some(cycle) = self.cycle.as_mut() else {
            return;
        };
        match effect {
            Effect::Reload(fire) => cycle.deferred.reloads.push(fire),
            Effect::Hot { files, sources } => {
                let hot = cycle.deferred.hot.get_or_insert_with(HotNotice::default);
                hot.files.extend(files);
                hot.sources.extend(sources);
            }
            Effect::Unavailable(_) | Effect::Stopped(_) => {}
        }
    }

    /// Drops a cycle whose views never drained, and says so once (§4.6 step 4).
    ///
    /// Nothing is signalled: `http`, dbproxy and the scheduler keep running with
    /// the topology that was serving, which cannot kill a `dev` tree over one
    /// slow request. The scheduler already has the all-views transaction, so the
    /// next request gets a fresh view. The first abandon starts one retry, and a
    /// retry that is abandoned too only warns.
    pub(super) fn abandon_cycle(&mut self, wedged: &[String]) {
        let Some(cycle) = self.cycle.take() else {
            return;
        };
        self.reloading = false;
        let Cycle {
            files,
            reason,
            retried,
            deferred: Deferred { reloads, hot },
            ..
        } = cycle;
        self.warn(if retried {
            gave_up_warning(wedged)
        } else {
            retrying_warning(wedged)
        });
        let mut retry_files = files;
        let mut retry_reason = reason;
        for fire in reloads {
            if !fire.needs_cycle() {
                self.reload_all(&fire);
            } else if !retried {
                // The most recent reload the retry carries names the retry's reason.
                retry_reason = fire.reason;
                retry_files.extend(fire.files);
            }
        }
        if let Some(HotNotice { files, sources }) = hot {
            let files: Vec<PathBuf> = files.into_iter().collect();
            let sources: Vec<Source> = sources.into_iter().collect();
            self.reload_hot(&files, &sources);
        }
        if !retried {
            retry_files.sort();
            retry_files.dedup();
            self.start_cycle(&retry_files, retry_reason, true);
        }
    }
}

/// The first abandon's sentence: the retry is starting now.
fn retrying_warning(wedged: &[String]) -> String {
    format!(
        "live reload: {} for {}s; the reload was abandoned, the previous topology keeps \
         serving — trying once more with the file as it is now",
        kept_alive(wedged),
        CYCLE_GRACE.as_secs()
    )
}

/// The retry's abandon: no further attempt. It says what was not applied and what
/// the operator should do.
fn gave_up_warning(wedged: &[String]) -> String {
    format!(
        "live reload: {} for {}s; the reload was abandoned again, the previous topology \
         keeps serving and a save made during the wait was not applied; save again once \
         {} (or restart blastit dev if it is stuck)",
        kept_alive(wedged),
        CYCLE_GRACE.as_secs(),
        awaited_request(wedged)
    )
}

/// Who kept the drain waiting, in the words both warnings share: one route, several
/// routes, or no route when the wedged view maps to none.
fn kept_alive(wedged: &[String]) -> String {
    match wedged {
        [] => "a view kept the reload waiting".to_string(),
        [route] => format!("route \"{route}\" kept a view alive"),
        routes => format!("routes {} kept views alive", quoted(routes)),
    }
}

/// The request the operator waits for, named by the route(s) it runs on.
fn awaited_request(wedged: &[String]) -> String {
    match wedged {
        [] => "the request has finished".to_string(),
        [route] => format!("the request on route \"{route}\" has finished"),
        routes => format!("the requests on routes {} have finished", quoted(routes)),
    }
}

/// Each route name in double quotes, joined with commas.
fn quoted(routes: &[String]) -> String {
    routes
        .iter()
        .map(|route| format!("\"{route}\""))
        .collect::<Vec<_>>()
        .join(", ")
}
