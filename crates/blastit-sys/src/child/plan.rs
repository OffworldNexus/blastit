//! The description of one view child, before its fork: the identity it keeps, the
//! filter it installs, and whether it leads a process group.
//!
//! These are the values a caller builds and hands to [`super::enter`]; the sequence
//! that runs them stays in [`super`], so no caller can arrange the steps differently.

use super::ChildIo;
use crate::{SeccompRole, SignalMask};

/// What identity the child keeps.
///
/// Built by the composition root, which is the only place that knows the boot
/// mode: [`Privileges::DropTo`] in production, [`Privileges::Shared`] for
/// `dev`/`check`. A view crate copies the value into its [`ChildPlan`] and
/// never constructs it — the child cannot see the mode after the `execve`
/// barrier, so a child-side choice would be forgeable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Privileges {
    /// Drop to this uid: `setgroups`, `setresgid`, `setresuid`, and every
    /// capability set cleared ([`crate::drop_privileges`]).
    DropTo(u32),
    /// Keep init's identity (`dev`/`check` only: one uid for the whole boot).
    Shared,
}

/// Which seccomp filter the child installs.
///
/// The mode exists only in the composition root (see [`Privileges`]):
/// [`Filter::Seccomp`] in every mode, [`Filter::Off`] only for an explicit
/// `BLASTIT_SECCOMP=0`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    /// Install `role`'s filter ([`crate::install`]).
    Seccomp(SeccompRole),
    /// Install nothing.
    Off,
}

/// One view child, as the parent describes it before the fork.
#[derive(Debug)]
pub struct ChildPlan {
    /// What a failure is prefixed with, so the child's one log line names the
    /// process: `view app` for a WSGI view, for instance.
    pub name: String,
    /// Descriptors, limits and working directory.
    pub io: ChildIo,
    /// The identity the child keeps.
    pub privileges: Privileges,
    /// The filter the child installs.
    pub filter: Filter,
    /// Whether the child becomes its own process-group leader.
    ///
    /// Set by the two boot probes (PHP and Node) alone, which end the whole group
    /// with [`crate::end_probe`] (`#516`): the served worker and view forks are not
    /// group leaders, and supervision kills them by pid.
    pub pgroup: bool,
    /// The mask stage 1 saved before the fork, to restore in the child.
    /// `None` keeps the inherited mask (the probe).
    pub mask: Option<SignalMask>,
}
