//! The hot notice: what the supervisor writes back to a Vite view when one of
//! its module-graph files changed (`ADR-0018` point 6).
//!
//! The view is not restarted. It receives the changed paths it holds on the same
//! report descriptor it writes its batches to, and invalidates them in Vite's
//! module graph. The bootstrap decodes this shape in
//! `crates/blastit-view-node/bootstrap/view.mjs`; the `e2e_node_dev` legs prove the
//! round trip, because a notice the view cannot read is a view serving stale code.

use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

/// What [`super::ReportTable::notify_hot`] reached.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Notified {
    /// The sources that were sent a notice naming at least one of the files, each
    /// once, sorted: a route's several workers are one view to the scheduler.
    pub sources: Vec<super::Source>,
    /// A write was refused: some view may not have heard of a change.
    pub failed: bool,
}

/// The `kind` byte of a hot notice (`'H'`).
pub const NOTICE_HOT: u8 = b'H';

/// One notice: `u8 version (= VERSION), u8 kind (= NOTICE_HOT), u16 count,
/// count * { u16 len, len * u8 }`, little-endian. The paths are absolute and were
/// admitted to the union, so each fits `MAX_PATH_BYTES`.
#[must_use]
pub fn encode_hot_notice(paths: &[PathBuf]) -> Vec<u8> {
    let mut out = vec![blastit_view::loaded::VERSION, NOTICE_HOT];
    let count = u16::try_from(paths.len()).unwrap_or(u16::MAX);
    out.extend_from_slice(&count.to_le_bytes());
    for path in paths {
        let bytes = path.as_os_str().as_bytes();
        let len = u16::try_from(bytes.len()).unwrap_or(u16::MAX);
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(bytes);
    }
    out
}
