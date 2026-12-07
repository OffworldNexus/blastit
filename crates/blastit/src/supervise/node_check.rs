//! A Node save's check (#643): the views of a Node app restart only once a probe view has
//! loaded the saved entry, the same rule the Python probe keeps (`load_probe.rs`).
//!
//! The probe is a throwaway view forked from this boot's first Node slot, under the
//! identity and the filter that slot is served with, and polled from the loop
//! ([`blastit_view_node::ProbeWatch`]), never waited on. Its verdict is `READY` or the
//! refusal sentence. The views restart only on `READY`, and only then is the entry the
//! check recorded committed as the one they are pinned to. A refusal leaves the views and
//! their pin as they were, so the last working version keeps serving.
//!
//! A cycle a Blastfile save asks for (`Then::Drain`) is checked by the same probe, before
//! it drains anything: the replacement would otherwise be the first to load the entry.
//!
//! One check runs at a time. A save that arrives while a check runs is held, and one more
//! check runs after the verdict (`start_pending_node_check`). A cycle asked for while a
//! check runs is held too, and replayed through `begin_cycle` after the verdict; the
//! replayed check reads the disk after the held save, so it also covers that save. A probe
//! that cannot start is not a refusal: the reload goes on as it always did.

use std::path::PathBuf;
use std::time::Duration;

use blastit_events::ReloadReason;
use blastit_view_node::{EntryRecord, ProbeWatch};

use super::load_probe::{LoadProbe, Stamp, Then, Watch};
use super::{Supervisor, view_home, view_nproc};
use crate::child::Deadline;
use crate::node_view::NodeSlot;

/// A Node save a check decides: the files it changed, why, and the entry identity the
/// check recorded for it, which is committed only if the app loads.
pub(super) struct NodeSave {
    pub(super) files: Vec<PathBuf>,
    pub(super) reason: ReloadReason,
    pub(super) record: Option<EntryRecord>,
}

impl NodeSave {
    /// Folds a save into the one `slot` holds: the files are joined, the reason is the
    /// newest one.
    fn absorb(slot: &mut Option<NodeSave>, files: &[PathBuf], reason: ReloadReason) {
        let save = slot.get_or_insert_with(|| NodeSave {
            files: Vec::new(),
            reason,
            record: None,
        });
        save.reason = reason;
        save.files.extend_from_slice(files);
        save.files.sort();
        save.files.dedup();
    }
}

/// The Node saves a check holds back.
#[derive(Default)]
pub(super) struct NodeSaves {
    /// A Node save that arrived while a check ran: one more check runs after its verdict.
    pub(super) pending: Option<NodeSave>,
    /// A cycle a Blastfile save asked for while a check ran: replayed after its verdict.
    pub(super) held_cycle: Option<NodeSave>,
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

    /// Whether the running probe is a Node check.
    pub(super) fn node_probe_running(&self) -> bool {
        self.probe.as_ref().is_some_and(LoadProbe::is_node)
    }

    /// A Node save: checked before any view restarts. A check already running, or a held
    /// cycle that will replay the disk, is not cut short: the save is held, and checked
    /// after the verdict.
    pub(super) fn reload_node(&mut self, files: &[PathBuf], reason: ReloadReason) {
        if self.probe.is_some() || self.node_saves.held_cycle.is_some() {
            NodeSave::absorb(&mut self.node_saves.pending, files, reason);
            return;
        }
        let save = NodeSave {
            files: files.to_vec(),
            reason,
            record: None,
        };
        self.ask_probe(Then::Reload(Box::new(save)));
    }

    /// A cycle a Blastfile save asked for while a Node check runs: held until the verdict.
    pub(super) fn hold_cycle(&mut self, files: &[PathBuf], reason: ReloadReason) {
        NodeSave::absorb(&mut self.node_saves.held_cycle, files, reason);
    }

    /// Starts what the held saves are owed once no check or cycle is in progress: a held
    /// cycle replays first, and a held Node save is checked after it, unless that replay
    /// started a check of its own (which covers the save).
    pub(super) fn start_pending_node_check(&mut self) {
        if self.probe.is_some() || self.cycle.is_some() || self.shutting_down {
            return;
        }
        if let Some(save) = self.node_saves.held_cycle.take() {
            self.begin_cycle(&save.files, save.reason);
        }
        if self.probe.is_some() || self.cycle.is_some() {
            return;
        }
        if let Some(save) = self.node_saves.pending.take() {
            self.ask_probe(Then::Reload(Box::new(save)));
        }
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
            // This check reads the disk after every held Node save, so each is covered.
            self.node_saves.pending = None;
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
        boot.start_probe(slot).ok()
    }

    /// The reload a save gets when its check cannot run: the entry is recorded again and
    /// the views restart, as they did before the check existed.
    pub(super) fn reload_unprobed(&mut self, save: NodeSave) {
        self.repin_node_entry();
        self.publish_reload(&save.files, save.reason);
    }

    /// The app loaded: the entry the check recorded is the one the views are pinned to from
    /// now on, and the views restart.
    pub(super) fn publish_checked(&mut self, save: NodeSave) {
        if let (Some(boot), Some(record)) = (self.node.as_mut(), save.record) {
            boot.commit_entry(record);
        }
        self.publish_reload(&save.files, save.reason);
    }

    /// A refusal of a Node check, named by its entry the way a boot refusal is
    /// (`Node entry "<path>": …`), so the file is named once in the warning.
    pub(super) fn named_node_refusal(&self, sentence: &str) -> String {
        match self.node.as_ref() {
            Some(boot) => boot.named_refusal(sentence),
            None => sentence.to_string(),
        }
    }
}
