//! The app checks (#643): a save of an entry with a check is checked before its views
//! reload, one check at a time. A Node check is a probe view that loads the entry
//! (`node_check.rs`); a PHP check compiles it in a contained child
//! (`blastit-view-php`'s `lint`). The two share the save holding here, and differ in
//! what a verdict does: a Node refusal answers the refusal page until a save that loads
//! (#643), while a PHP compile failure is one warning and the reload goes on (PHP answers
//! the error per request until a save that compiles).
//!
//! A save that arrives while a check runs is held, and checked after the verdict
//! (`start_pending_app_check`). A cycle a Blastfile save asks for while a check runs
//! is held too, and replayed after the verdict. A check that cannot start is not a
//! refusal: the reload goes on as it always did.

use std::path::PathBuf;
#[cfg(feature = "php")]
use std::time::Duration;

use blastit_events::ReloadReason;
#[cfg(feature = "php")]
use blastit_view::spawn::ForkProtocol;
#[cfg(feature = "php")]
use blastit_view_php::lint::LintWatch;

use super::Supervisor;
use super::load_probe::LoadProbe;
#[cfg(feature = "php")]
use super::load_probe::Stamp;
#[cfg(feature = "node")]
use super::node_check::NodeSave;
use super::then::{Then, Watch};
#[cfg(feature = "php")]
use crate::child::Deadline;

/// A save an app check decides: the files it changed, and why.
pub(super) struct AppSave {
    pub(super) files: Vec<PathBuf>,
    pub(super) reason: ReloadReason,
}

impl AppSave {
    pub(super) fn new(files: &[PathBuf], reason: ReloadReason) -> Self {
        Self {
            files: files.to_vec(),
            reason,
        }
    }

    /// Folds a save into the one `slot` holds: the files are joined, the reason is the
    /// newest one.
    fn absorb(slot: &mut Option<AppSave>, files: &[PathBuf], reason: ReloadReason) {
        let save = slot.get_or_insert_with(|| AppSave {
            files: Vec::new(),
            reason,
        });
        save.reason = reason;
        save.files.extend_from_slice(files);
        save.files.sort();
        save.files.dedup();
    }
}

/// The saves an app check holds back.
#[derive(Default)]
pub(super) struct AppSaves {
    /// A save that arrived while a check ran: one more check runs after its verdict.
    pub(super) pending: Option<AppSave>,
    /// A cycle a Blastfile save asked for while a check ran: replayed after its verdict.
    pub(super) held_cycle: Option<AppSave>,
}

impl LoadProbe {
    /// A PHP entry's compile check, with its clock started (#643).
    #[cfg(feature = "php")]
    pub(super) fn php(
        watch: LintWatch,
        limit: Duration,
        then: Then,
        checked: usize,
        seen: Vec<(PathBuf, Stamp)>,
        moves: u8,
    ) -> Self {
        Self {
            pid: watch.pid(),
            exited: None,
            watch: Watch::Php(Box::new(watch)),
            deadline: Deadline::after(limit),
            limit,
            then,
            checked,
            seen,
            moves,
        }
    }

    /// Whether this probe checks an entry with a check of its own: a Node load or a PHP
    /// compile. Such a check holds a cycle and a save until its verdict.
    pub(super) fn is_app_check(&self) -> bool {
        match self.watch {
            Watch::Python { .. } => false,
            #[cfg(feature = "node")]
            Watch::Node(_) => true,
            #[cfg(feature = "php")]
            Watch::Php(_) => true,
        }
    }

    /// Whether this probe is a PHP compile check, whose verdict is advisory (#643).
    pub(super) fn is_lint(&self) -> bool {
        match self.watch {
            Watch::Python { .. } => false,
            #[cfg(feature = "node")]
            Watch::Node(_) => false,
            #[cfg(feature = "php")]
            Watch::Php(_) => true,
        }
    }
}

impl Supervisor<'_> {
    /// Whether a save of this boot's entry is checked before any view restarts: a Node
    /// entry (`node_check.rs`) or a PHP entry (#643).
    pub(super) fn app_check_applies(&self) -> bool {
        #[cfg(feature = "node")]
        let node = self.node_check_applies();
        #[cfg(not(feature = "node"))]
        let node = false;
        #[cfg(feature = "php")]
        let php = self.php_check_applies();
        #[cfg(not(feature = "php"))]
        let php = false;
        node || php
    }

    /// Whether a PHP entry is compiled before a save reloads it (#643): a dev boot with
    /// reload on, and a PHP slot.
    #[cfg(feature = "php")]
    fn php_check_applies(&self) -> bool {
        self.dev.is_some()
            && self.reload.is_some()
            && self.reload_source.is_some()
            && self.php.iter().any(Option::is_some)
    }

    /// Whether the running probe checks an app entry (a Node load or a PHP compile).
    pub(super) fn app_probe_running(&self) -> bool {
        self.probe.as_ref().is_some_and(LoadProbe::is_app_check)
    }

    /// A save of an app with an entry check: checked before any view restarts. A check
    /// already running, or a held cycle that will replay the disk, is not cut short: the
    /// save is held, and checked after the verdict.
    pub(super) fn reload_app(&mut self, files: &[PathBuf], reason: ReloadReason) {
        if self.probe.is_some() || self.app_saves.held_cycle.is_some() {
            AppSave::absorb(&mut self.app_saves.pending, files, reason);
            return;
        }
        let then = self.app_then(AppSave::new(files, reason));
        self.ask_probe(then);
    }

    /// The check a save is owed, as the boot's entry decides it: a Node save's probe, or
    /// a PHP save's compile check.
    fn app_then(&self, save: AppSave) -> Then {
        #[cfg(feature = "node")]
        if self.node_check_applies() {
            return Then::Reload(Box::new(NodeSave::new(save)));
        }
        Then::Lint(Box::new(save))
    }

    /// A cycle a Blastfile save asks for while an app check runs: held until the verdict.
    pub(super) fn hold_cycle(&mut self, files: &[PathBuf], reason: ReloadReason) {
        AppSave::absorb(&mut self.app_saves.held_cycle, files, reason);
    }

    /// Starts what the held saves are owed once no check or cycle is in progress: a held
    /// cycle replays first, and a held save is checked after it, unless that replay
    /// started a check of its own (which covers the save).
    pub(super) fn start_pending_app_check(&mut self) {
        if self.probe.is_some() || self.cycle.is_some() || self.shutting_down {
            return;
        }
        if let Some(save) = self.app_saves.held_cycle.take() {
            self.begin_cycle(&save.files, save.reason);
        }
        if self.probe.is_some() || self.cycle.is_some() {
            return;
        }
        if let Some(save) = self.app_saves.pending.take() {
            let then = self.app_then(save);
            self.ask_probe(then);
        }
    }

    /// One app check, as `run_check` starts it. A Node entry is checked by its probe
    /// view (`run_node_check`); a PHP entry by its compile check, whose verdict decides
    /// only the warning. A check that cannot start decides at once, as it did before the
    /// check existed.
    #[cfg_attr(not(any(feature = "node", feature = "php")), allow(unused_variables))]
    pub(super) fn run_app_check(&mut self, then: Then, announce: bool, moves: u8) {
        #[cfg(feature = "node")]
        if self.node_check_applies() {
            return self.run_node_check(then, announce, moves);
        }
        // Only a save's compile check runs the PHP probe. A Blastfile cycle (`Drain`, `Stop`) is
        // never compiled or refused for an entry it did not save: it is decided as the no-probe
        // path decides it (#643).
        #[cfg(feature = "php")]
        if matches!(then, Then::Lint(_)) {
            // The app files are stamped before the child is forked, so a write it makes is
            // always after the stamp (`run_check`).
            let checked = self.cycle_saves();
            let seen = self.snapshot_app();
            if let Some(limit) = self.reload_source.as_ref().map(|source| source.load_limit)
                && let Some(watch) = self.spawn_php_lint()
            {
                if announce {
                    self.notice(then.announcement("PHP entry"));
                }
                self.probe = Some(LoadProbe::php(watch, limit, then, checked, seen, moves));
                return;
            }
        }
        self.decide_unprobed(then);
    }

    /// The compile check of the boot's first PHP entry, forked the way its worker is.
    /// `None` when the fork is refused.
    #[cfg(feature = "php")]
    fn spawn_php_lint(&self) -> Option<LintWatch> {
        let index = self.php.iter().position(Option::is_some)?;
        let binding = self.php.get(index)?.as_ref()?;
        // A save is only ever checked under `dev`, which shares the caller's uid, so no
        // `RLIMIT_NPROC` applies (`R21`).
        let limits = blastit_sys::Rlimits {
            nproc: None,
            nofile: Some(blastit_view_php::spawn::VIEW_NOFILE),
            core_zero: true,
        };
        let protocol = if self.hooks.is_some() {
            ForkProtocol::InterpreterLive
        } else {
            ForkProtocol::NoInterpreter
        };
        let forker = |protocol| crate::forking::fork_for(protocol, self.hooks);
        blastit_view_php::lint::spawn(binding, limits, self.mask, &forker, protocol).ok()
    }
}
