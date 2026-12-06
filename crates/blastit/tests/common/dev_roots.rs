//! The ephemeral runtime root of one `blastit dev` boot, looked for in `/tmp`.
//!
//! `/tmp` is shared: a boot that was killed leaves its root behind, and the
//! kernel reuses a pid once it wraps, so a root named with a pid can predate the
//! boot under test. Take a [`snapshot`] before the boot starts; afterwards
//! [`created_by`] is the one root that is new since then and carries the boot's
//! pid. A boot's root is under `/tmp` when its environment names no usable
//! runtime directory, or when a socket below its own base would not fit an
//! `AF_UNIX` path (the long-`TMPDIR` case), so the suites look only there.

use std::collections::BTreeSet;
use std::path::PathBuf;

/// The `blastit-dev-<uid>-*` entries directly inside `/tmp`.
pub fn snapshot() -> BTreeSet<String> {
    let own = format!("blastit-dev-{}-", rustix::process::geteuid().as_raw());
    std::fs::read_dir("/tmp")
        .expect("reading /tmp")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(&own))
        .collect()
}

/// Every root of the boot with `pid` that is not in `before`.
///
/// Call it with the pid after `Boot::start` or `Dev::start`: a boot that lost
/// its port is relaunched under a new pid.
pub fn created_since(before: &BTreeSet<String>, pid: u32) -> Vec<PathBuf> {
    let prefix = format!("blastit-dev-{}-{pid}-", rustix::process::geteuid().as_raw());
    snapshot()
        .difference(before)
        .filter(|name| name.starts_with(&prefix))
        .map(|name| PathBuf::from("/tmp").join(name))
        .collect()
}

/// The one root the boot with `pid` created. Panics when there is none or more
/// than one, because then the harness cannot tell which root is the boot's.
pub fn created_by(before: &BTreeSet<String>, pid: u32) -> PathBuf {
    match created_since(before, pid).as_slice() {
        [root] => root.clone(),
        [] => panic!("the boot with pid {pid} created no ephemeral root under /tmp"),
        many => panic!(
            "the boot with pid {pid} created {} ephemeral roots under /tmp, expected one: {many:?}",
            many.len()
        ),
    }
}
