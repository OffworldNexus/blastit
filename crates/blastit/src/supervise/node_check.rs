//! A Node save's check (#643): the views of a Node app restart only once a probe view has
//! loaded the saved entry, the same rule the Python probe keeps (`load_probe.rs`).
//!
//! The probe is a throwaway view forked from this boot's first Node slot, under the
//! identity and the filter that slot is served with, and polled from the loop
//! ([`blastit_view_node::ProbeWatch`]), never waited on. Its verdict is `READY` or the
//! refusal sentence. The views restart only on `READY`, and only then is the entry the
//! check recorded committed as the one they are pinned to. A refusal leaves the views and
//! their pin as they were, and the scheduler is told the app is broken: requests answer the
//! refusal page until a save that loads (#643).
//!
//! The holding of saves and cycles is shared with the PHP compile check (`app_check.rs`);
//! this file is what a Node save adds to it.

use blastit_view::spawn::ForkProtocol;
use blastit_view_node::{EntryRecord, ProbeWatch};

use super::Supervisor;
use super::app_check::AppSave;
use super::load_probe::{LoadProbe, Stamp};
use super::then::{Then, Watch};
use super::{view_home, view_nproc};
use crate::child::Deadline;
use crate::node_view::NodeSlot;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A Node save a check decides: the save, and the entry identity the check recorded for
/// it, which is committed only if the app loads.
pub(super) struct NodeSave {
    pub(super) save: AppSave,
    pub(super) record: Option<EntryRecord>,
}

impl NodeSave {
    /// A Node save not yet recorded.
    pub(super) fn new(save: AppSave) -> Self {
        Self { save, record: None }
    }
}

impl LoadProbe {
    /// A Node view's boot probe, with its clock started (#643).
    pub(super) fn node(
        watch: ProbeWatch,
        limit: Duration,
        then: Then,
        checked: usize,
        seen: Vec<(PathBuf, Stamp)>,
        moves: u8,
    ) -> Self {
        Self {
            pid: watch.pid(),
            exited: None,
            watch: Watch::Node(Box::new(watch)),
            deadline: Deadline::after(limit),
            limit,
            then,
            checked,
            seen,
            moves,
        }
    }

    /// Whether this is a Node check (#643).
    pub(super) fn is_node(&self) -> bool {
        matches!(self.watch, Watch::Node(_))
    }
}

impl Supervisor<'_> {
    /// Whether a save of this boot's Node views is checked by a probe first: a dev boot with
    /// reload on, and a Node view with an entry to load (not Vite, `ADR-0018` point 6).
    pub(super) fn node_check_applies(&self) -> bool {
        self.dev.is_some()
            && self.reload.is_some()
            && self.reload_source.is_some()
            && self.node.as_ref().is_some_and(|boot| boot.probes_entry())
    }

    /// One Node check, as `run_check` starts it: the disk is stamped, the entry is recorded
    /// before the probe loads it, the probe is forked, and `progress_probe` decides on its
    /// verdict. A probe that cannot start decides at once, as it did before the probe.
    pub(super) fn run_node_check(&mut self, then: Then, announce: bool, moves: u8) {
        let mut then = then;
        let checked = self.cycle_saves();
        let seen = self.snapshot_app();
        if let Then::Reload(save) = &mut then {
            match self.record_node_entry() {
                Ok(record) => save.record = Some(record),
                // An entry this boot cannot pin cannot be served: the save is refused, and the
                // views keep the pin and the processes they have.
                Err(sentence) => return self.refuse_save(&sentence),
            }
        }
        if matches!(then, Then::Drain(_)) {
            // This check reads the disk after every held save, so each is covered.
            self.app_saves.pending = None;
        }
        let Some(limit) = self.reload_source.as_ref().map(|source| source.load_limit) else {
            return self.decide_unprobed(then);
        };
        let Some(watch) = self.spawn_node_probe() else {
            return self.decide_unprobed(then);
        };
        if announce {
            self.notice(then.announcement("Node app"));
        }
        self.probe = Some(LoadProbe::node(watch, limit, then, checked, seen, moves));
    }

    /// Records the entry as the boot's Node view names it, without pinning it yet.
    fn record_node_entry(&self) -> Result<EntryRecord, String> {
        match self.node.as_ref() {
            Some(boot) => boot.record_entry(),
            None => Err("this boot has no Node view".to_string()),
        }
    }

    /// The probe view a check polls: forked from this boot's first Node slot, under the
    /// identity and the filter that slot is served with. `None` when the fork is refused.
    fn spawn_node_probe(&self) -> Option<ProbeWatch> {
        let boot = self.node.as_ref()?;
        let index = boot.first_slot();
        let info = self.routes.get(index)?;
        let (dir, drop_privileges) = view_home(self.dev.as_ref(), index, info.uid);
        // The project root: the directory of the Blastfile, as the kernel names it, so a
        // refusal quotes only an entry file under it (#643).
        let root = std::fs::canonicalize(&self.cfg.manifest)
            .ok()
            .and_then(|path| path.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."));
        let slot = NodeSlot {
            index,
            info,
            plans: &self.plans,
            egress: self.egress.get(index).copied().unwrap_or(false),
            dir: &dir,
            nproc: view_nproc(self.cfg.view_worker_cap(), drop_privileges),
            limits: self.limits,
            mask: self.mask,
            hooks: self.hooks,
            report: None,
        };
        boot.start_probe(slot, root).ok()
    }

    /// The reload a Node save gets when its check cannot run: the entry is recorded again
    /// and the views restart, as they did before the check existed.
    pub(super) fn reload_unprobed(&mut self, save: NodeSave) {
        self.repin_node_entry();
        self.publish_reload(&save.save.files, save.save.reason);
    }

    /// The app loaded: the entry the check recorded is the one the views are pinned to from
    /// now on, and the views restart.
    pub(super) fn publish_checked(&mut self, save: NodeSave) {
        if let (Some(boot), Some(record)) = (self.node.as_mut(), save.record) {
            boot.commit_entry(record);
        }
        // The probe loaded the entry: the app is served again, before the views restart (#643).
        self.dev_ok();
        self.publish_reload(&save.save.files, save.save.reason);
    }

    /// A refusal of a Node check, named by its entry the way a boot refusal is
    /// (`Node entry "<path>": …`), so the file is named once in the warning. A syntax error
    /// gets its line as a dev boot's does (`node --check`, bounded by `within`, #645).
    pub(super) fn named_node_refusal(&self, sentence: &str, within: Duration) -> String {
        let Some(boot) = self.node.as_ref() else {
            return sentence.to_string();
        };
        let protocol = if self.hooks.is_some() {
            ForkProtocol::InterpreterLive
        } else {
            ForkProtocol::NoInterpreter
        };
        let forker = |protocol| crate::forking::fork_for(protocol, self.hooks);
        boot.named_refusal(sentence, within, &forker, protocol)
    }
}
