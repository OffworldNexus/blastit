//! What a Node view refuses, as one sentence each: the file, the reason and the fix.

use std::io;
use std::path::PathBuf;

/// Why a Node view could not be prepared, started or kept running.
#[derive(Debug, thiserror::Error)]
pub enum NodeError {
    /// A file the view would run or load is not one it may: the wrong kind, a
    /// wrong owner or mode, or an entry name Blastit refuses.
    #[error("{what} {}: {reason}", path.display())]
    Refused {
        /// Which of the four pinned objects: `node`, `shim`, `bootstrap` or `entry`.
        what: &'static str,
        /// The path that was refused.
        path: PathBuf,
        /// What is wrong with it, and the fix.
        reason: String,
    },
    /// A pinned file no longer has the identity it had at boot.
    #[error("{what} {} was replaced after boot ({reason}); restart blastit so the pins are taken again", path.display())]
    Replaced {
        /// Which of the four pinned objects changed.
        what: &'static str,
        /// The path that changed.
        path: PathBuf,
        /// The identity field that differs.
        reason: String,
    },
    /// A filesystem call failed while the pins or the bootstrap were prepared.
    #[error("{what} {}: {source}", path.display())]
    Io {
        /// What was being done.
        what: &'static str,
        /// The path involved.
        path: PathBuf,
        /// The system error.
        #[source]
        source: io::Error,
    },
}
