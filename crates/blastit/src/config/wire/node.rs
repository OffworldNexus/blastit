//! The `node` member of the stage-1 document: the binary and the shim stage 0
//! resolved for `entrypoint node` (`ADR-0018` §4).

use std::path::PathBuf;

use serde::Deserialize;

use super::super::types::NodeHandoff;

/// The member as stage 0 writes it: two paths, the path `node` was named by when
/// that differs from the file (a link on the way to it), and the version it printed.
#[derive(Deserialize)]
pub(super) struct NodeWire {
    binary: String,
    shim: String,
    link: Option<String>,
    version: String,
}

impl NodeWire {
    pub(super) fn into_handoff(self) -> NodeHandoff {
        NodeHandoff {
            binary: PathBuf::from(self.binary),
            shim: PathBuf::from(self.shim),
            link: self.link.map(PathBuf::from),
            version: self.version,
        }
    }
}
