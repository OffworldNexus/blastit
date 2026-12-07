//! What a view fork hands its parent, whichever runtime forked it (§4.3).

use std::os::fd::OwnedFd;

use blastit_sys::Pid;

/// A freshly forked worker of either runtime, as the parent sees it.
/// `ForkedView` (WSGI) and `ForkedPhpView` (embedded PHP) describe the same
/// five things, so the supervisor's bookkeeping — `SPAWNED`, the two log pipes,
/// the pid maps, the `process.spawned` event — is written once instead of once
/// per backend (§4.3).
pub(crate) struct Forked {
    pub(crate) pid: Pid,
    pub(crate) scheduler_end: OwnedFd,
    pub(crate) stdout: OwnedFd,
    pub(crate) stderr: OwnedFd,
    pub(crate) fork_ms: f64,
}

#[cfg(feature = "python")]
impl From<crate::py_view::ForkedView> for Forked {
    fn from(view: crate::py_view::ForkedView) -> Self {
        Self {
            pid: view.pid,
            scheduler_end: view.scheduler_end,
            stdout: view.stdout,
            stderr: view.stderr,
            fork_ms: view.fork_ms,
        }
    }
}

#[cfg(feature = "php")]
impl From<blastit_view_php::ForkedPhpView> for Forked {
    fn from(view: blastit_view_php::ForkedPhpView) -> Self {
        Self {
            pid: view.pid,
            scheduler_end: view.scheduler_end,
            stdout: view.stdout,
            stderr: view.stderr,
            fork_ms: view.fork_ms,
        }
    }
}
