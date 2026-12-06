//! The lab budgets every boot is given, and the one place they are read and defaulted.
//!
//! A boot starts from an empty environment (`env_clear`), so a variable a lab sets on
//! the test process never reaches it unless the harness forwards it by name. This
//! file holds that list, and the one lab value a boot may default to. It is a
//! decision, like the coverage sink `exec.rs` forwards: a budget bounds how long a
//! boot may spend (an entrypoint probe's CPU), it never switches a behaviour, so
//! forwarding it cannot change what a case is about. Nothing else is forwarded; a
//! suite that wants another variable names it itself.
//!
//! `boot.rs` (the facade) and `node_boot.rs` (the Node boots that build their own
//! command) both include this file, so the list and the value are written once and
//! both paths use the same ones. Process forwarding and a case's own budget
//! ([`Forwarded::from_pairs`]) are the same lookup: only the source differs.

use std::ffi::OsString;
use std::process::Command;

/// `BLASTIT_PROBE_TIMEOUT_MS`: the CPU budget of an entrypoint probe. A loaded lab
/// host can need more than the 5000 ms default to start PHP or Node.
pub const PROBE_TIMEOUT_MS: &str = "BLASTIT_PROBE_TIMEOUT_MS";

/// The variables forwarded from the test process to every boot, by name.
pub const LAB_BUDGETS: &[&str] = &[PROBE_TIMEOUT_MS];

/// The probe budget a boot gets when the test process exports none. A Node or PHP
/// entry on a loaded host needs more CPU than the 5000 ms product default, and these
/// cases test the app, not the probe's patience. A budget the process exports wins
/// over it, and a case's own `.env` wins over both.
pub const LAB_PROBE_TIMEOUT_MS: u64 = 120_000;

/// The lab budgets one boot is given, as name and value pairs.
#[derive(Default)]
pub struct Forwarded {
    pairs: Vec<(String, OsString)>,
}

impl Forwarded {
    /// The budgets this test process exports, for each name in [`LAB_BUDGETS`]. An
    /// unset name stays unset: a boot built with this gets no default.
    pub fn from_process() -> Self {
        Self::from_lookup(|name| std::env::var_os(name))
    }

    /// [`Forwarded::from_process`], with the lab default ([`LAB_PROBE_TIMEOUT_MS`]) for
    /// each budget the process leaves unset. This is the default layer: it sits below
    /// what the process exports and below a suite's own `.env`.
    pub fn from_process_or_lab_default() -> Self {
        Self::from_lookup(|name| std::env::var_os(name).or_else(|| lab_default(name)))
    }

    /// The budgets `pairs` gives, so a case can name its own without touching the
    /// process environment. A name outside [`LAB_BUDGETS`] is not forwarded.
    #[allow(dead_code)] // only the prod-refusals suite names its own budget
    pub fn from_pairs(pairs: &[(&str, &str)]) -> Self {
        Self::from_lookup(|name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| OsString::from(*value))
        })
    }

    /// Asks `lookup` for each name in [`LAB_BUDGETS`] and keeps the ones it answers.
    fn from_lookup(lookup: impl Fn(&str) -> Option<OsString>) -> Self {
        let pairs = LAB_BUDGETS
            .iter()
            .filter_map(|&name| Some((name.to_owned(), lookup(name)?)))
            .collect();
        Self { pairs }
    }

    /// Sets each forwarded budget on `command`.
    pub fn apply(&self, command: &mut Command) {
        for (name, value) in &self.pairs {
            command.env(name, value);
        }
    }
}

/// The lab default for `name`, when it has one.
fn lab_default(name: &str) -> Option<OsString> {
    (name == PROBE_TIMEOUT_MS).then(|| OsString::from(LAB_PROBE_TIMEOUT_MS.to_string()))
}

/// Forwards this process's lab budgets to a raw `command`, defaulting the unset ones,
/// for a boot that builds its own command rather than through `boot.rs`.
pub fn forward_with_lab_default(command: &mut Command) {
    Forwarded::from_process_or_lab_default().apply(command);
}
