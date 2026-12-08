//! The save check's half of a Node boot (#643): a save of the entry is recorded, probed by a
//! view that leads its own group, and committed only once it loads; a refusal names the entry
//! the way a boot refusal does.

use std::io;
use std::path::PathBuf;
use std::time::Duration;

use blastit_view::spawn::{ForkProtocol, Forker};
use blastit_view_node::{EntryRecord, NodeMode, ProbeWatch};

use super::{ForkFor, NodeBoot, NodeSlot};

impl NodeBoot {
    /// A save's check refusal, named by the entry the way a boot refusal names it
    /// (`Node entry "<path>": …`). A syntax error gets its line from `node --check`, as a dev
    /// boot's refusal does (#645): a fresh child forked through `forker`, bounded by `within`.
    pub(crate) fn named_refusal(
        &self,
        sentence: &str,
        within: Duration,
        forker: Forker<'_>,
        protocol: ForkProtocol,
    ) -> String {
        let located = self.runtime.locate_syntax_error(
            sentence.to_owned(),
            &self.project,
            within,
            forker,
            protocol,
        );
        self.refusal(&located)
    }

    /// The first Node view slot: the one a save's check probes the entry for (#643).
    pub(crate) fn first_slot(&self) -> usize {
        self.first_slot
    }

    /// Whether a save's entry is checked by a probe view. A Vite boot loads the entry on its
    /// own, so it has no entry pin to check (`ADR-0018` point 6).
    pub(crate) fn probes_entry(&self) -> bool {
        self.mode == NodeMode::Serve
    }

    /// Records the entry as a save names it, without changing the pin the views run from
    /// (#643). The refusal is one sentence, naming the entry.
    pub(crate) fn record_entry(&self) -> Result<EntryRecord, String> {
        self.runtime
            .record_entry()
            .map_err(|err| self.refusal(&err))
    }

    /// Makes a recorded entry the one the views are pinned to, once the app has loaded.
    pub(crate) fn commit_entry(&mut self, record: EntryRecord) {
        self.runtime.commit_entry(record);
    }

    /// Forks the probe view a save's check polls (#643), under `slot`'s identity and filter.
    /// The probe leads its own process group, so ending it takes everything it started.
    ///
    /// # Errors
    ///
    /// Whatever the fork refuses with.
    ///
    /// `root` is the project root the refusal's `file:line` header must sit under (#643).
    pub(crate) fn start_probe(&self, slot: NodeSlot<'_>, root: PathBuf) -> io::Result<ProbeWatch> {
        let route = slot.info.name.clone();
        self.fork_view(slot, ForkFor::Probe)
            .map(|view| ProbeWatch::start_save(view, &route, root))
    }
}
