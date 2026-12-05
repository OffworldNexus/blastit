//! The deployment provenance decisions that `entrypoint php` and
//! `entrypoint node` share (`ADR-0010` §3, `ADR-0018` §4, design `R7`/`B2-R5`).
//!
//! A deployment boot authorises every path a route uid could replace, before a
//! listener binds. Both gates ask the same two questions, so both call these
//! functions and neither keeps its own copy. `blastit dev` and `blastit check`
//! never ask them (the PHP gate says why).

use std::path::Path;

use crate::host::{Claim, Provenance};

/// `R7`/`B2-R5`: the **object** decision a deployment boot hands the gate.
///
/// [`Provenance::check_objects`] is the whole public decision — ownership, no
/// file capabilities, and zero writable `DT_RPATH`/`DT_RUNPATH` entries — which
/// is why the gate takes a callback over it instead of re-implementing a
/// per-path test: the search-path half is private to [`crate::host`].
pub(super) fn object_is_protected(init_uid: u32, what: &str, path: &Path) -> Result<(), String> {
    Provenance {
        init_uid,
        objects: vec![Claim::new(what, path)],
        trees: Vec::new(),
    }
    .check_objects()
}

/// `R7`/`B2-R5`: the **tree** decision a deployment boot hands the gate.
///
/// Ownership and permissions only: a tree is read, never loaded. The gate takes
/// it as a second callback because one callback would silently drop the object
/// decision's search-path half (design §4.4 D5).
pub(super) fn tree_is_protected(init_uid: u32, path: &Path) -> Result<(), String> {
    Provenance {
        init_uid,
        objects: Vec::new(),
        trees: vec![Claim::new("the tree", path)],
    }
    .check_trees()
}
