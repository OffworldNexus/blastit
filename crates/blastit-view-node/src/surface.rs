//! What a Node boot's refusal may say of the application's own error (`ADR-0018` point 5,
//! `#398`, `#645`): the boot's [`Surface`], and the one refusal `blastit dev` adds a line to.

use std::path::Path;
use std::time::Duration;

use blastit_view::spawn::{ForkProtocol, Forker};

use crate::runtime::NodeRuntime;
use crate::syntax;

/// Which surface boots a Node view. A boot that fails on its first import says what
/// failed only under [`Surface::Dev`]: there the entry is the developer's own code. A
/// production refusal carries nothing the application wrote.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Surface {
    /// Production (`blastit`): a refusal names no part of the application's error.
    Production,
    /// `blastit dev`: a refusal names the failed import's class, its message and, when
    /// Node reports one, its file and line.
    Dev,
}

impl Surface {
    /// The word the bootstrap's `--surface=` flag takes.
    #[must_use]
    pub const fn flag(self) -> &'static str {
        match self {
            Self::Production => "production",
            Self::Dev => "dev",
        }
    }
}

impl NodeRuntime {
    /// `reason` with the line `node --check` reports for the entry appended, as ` (file:line)`
    /// (`#645`). Only a [`Surface::Dev`] boot runs the check, and only for the bootstrap's
    /// `SyntaxError` sentence. The check is a fresh child forked through `forker` (the composition
    /// root's fork, under `protocol`), bounded by `within`: see `syntax::entry_line`. Anything
    /// else, and a check that does not finish or prints no header, returns `reason` unchanged.
    #[must_use]
    pub fn locate_syntax_error(
        &self,
        reason: String,
        project: &Path,
        within: Duration,
        forker: Forker<'_>,
        protocol: ForkProtocol,
    ) -> String {
        const SYNTAX: &str = "the entry did not load: SyntaxError: ";
        if self.surface() != Surface::Dev || !reason.starts_with(SYNTAX) {
            return reason;
        }
        let Some(entry) = self.entry_path() else {
            return reason;
        };
        match syntax::entry_line(forker, protocol, self.node_fd(), entry, project, within) {
            Some(line) => format!("{reason} ({line})"),
            None => reason,
        }
    }
}
