//! Where an event came from: the [`Component`] that emitted it, and the child
//! [`Stream`] an app line was read from.

use std::fmt;

/// Which process emitted an event.
///
/// init stamps this from the pipe an event arrived on, so a view cannot forge
/// another component's events (§8.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Component {
    /// PID 1: startup, preload, process supervision, log collection.
    Init,
    /// The HTTP/1.1 front end.
    Http,
    /// Routing, admission control and worker budgets.
    Scheduler,
    /// The database proxy.
    Dbproxy,
    /// A sandboxed view process.
    View,
}

impl Component {
    /// The name used in the JSON stream.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Init => "init",
            Self::Http => "http",
            Self::Scheduler => "scheduler",
            Self::Dbproxy => "dbproxy",
            Self::View => "view",
        }
    }
}

impl fmt::Display for Component {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Which stream of a child process a line of app output came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Stream {
    /// Standard output, logged at [`crate::Level::Info`].
    Stdout,
    /// Standard error, logged at [`crate::Level::Warn`].
    Stderr,
}

impl Stream {
    /// The name used in the JSON stream.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stdout => "stdout",
            Self::Stderr => "stderr",
        }
    }
}
