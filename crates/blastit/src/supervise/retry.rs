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
//!
//! A drain whose deferred save breaks the app is abandoned by
//! [`Supervisor::abandon_refused_cycle`] instead (#537): one warning, no retry, since
//! a retry would probe the same broken file again.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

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

impl Deferred {
    /// How many of the reloads kept need the cycle and may have changed an app file.
    /// A save that names only the Blastfile changes nothing a probe loads (the probe
    /// runs the boot's own configuration), so it does not count. An overflow names no
    /// file at all, and it counts.
    fn cycle_saves(&self, manifest: &Path) -> usize {
        self.reloads
            .iter()
            .filter(|fire| {
                fire.needs_cycle()
                    && (fire.files.is_empty() || fire.files.iter().any(|file| file != manifest))
            })
            .count()
    }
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

    /// How many deferred reloads of the draining cycle may have changed an app file: the
    /// saves a probe of the disk must see before the scheduler is stopped (#537). `0`
    /// without a cycle.
    pub(super) fn cycle_saves(&self) -> usize {
        self.cycle
            .as_ref()
            .map_or(0, |cycle| cycle.deferred.cycle_saves(&self.cfg.manifest))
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
            deferred,
            ..
        } = cycle;
        self.warn(if retried {
            gave_up_warning(wedged)
        } else {
            retrying_warning(wedged)
        });
        let cycle_saves = self.replay_plain(deferred);
        if !retried {
            // The most recent save that needs the cycle names the retry's reason, and the
            // retry carries every file such a save changed.
            let mut retry_files = files;
            let mut retry_reason = reason;
            for fire in cycle_saves {
                retry_reason = fire.reason;
                retry_files.extend(fire.files);
            }
            retry_files.sort();
            retry_files.dedup();
            self.start_cycle(&retry_files, retry_reason, true);
        }
    }

    /// Drops a cycle whose app does not load, and says why once (#537). The old
    /// topology keeps serving, and no retry starts: a retry would probe the same broken
    /// file and warn again. The plain deferred reloads and the hot notice are replayed
    /// as in an abandon. A deferred save that needs the cycle is dropped on purpose: the
    /// next save that loads starts a cycle that re-reads the Blastfile and the app, so
    /// nothing a later save would apply is lost with it.
    pub(super) fn abandon_refused_cycle(&mut self, sentence: &str) {
        let Some(cycle) = self.cycle.take() else {
            return;
        };
        self.reloading = false;
        self.refuse_save(sentence);
        self.replay_plain(cycle.deferred);
    }

    /// Replays the deferred reloads that need no cycle, once each, and the hot notice.
    /// Returns the reloads that need the cycle, for the caller to apply or drop.
    fn replay_plain(&mut self, deferred: Deferred) -> Vec<Fire> {
        let Deferred { reloads, hot } = deferred;
        let (cycle_saves, plain): (Vec<Fire>, Vec<Fire>) =
            reloads.into_iter().partition(|fire| fire.needs_cycle());
        for fire in &plain {
            self.reload_all(fire);
        }
        if let Some(HotNotice { files, sources }) = hot {
            let files: Vec<PathBuf> = files.into_iter().collect();
            let sources: Vec<Source> = sources.into_iter().collect();
            self.reload_hot(&files, &sources);
        }
        cycle_saves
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
