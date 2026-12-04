//! Why the kernel refused the live-reload watcher with `EPERM`, decided from
//! facts the boot read at the moment of the refusal (`docs/design/dev-fanotify-reload.md`
//! §4.7).
//!
//! [`decide`] is pure over [`Facts`], so every row of the table is a unit test.
//! [`read_facts`] is the only I/O, and the boot calls it at the failure site;
//! nothing downstream reads `/proc` again.

use blastit_events::PermissionCause;
use blastit_sys::caps::{CapSet, Capabilities, Capability, parse_seccomp_mode, read_status};

/// The first kernel whose unprivileged `fanotify_init` opens the file-handle
/// group (`docs/research/2026-11-16-dev-fanotify-reload.md` §1.1). Before it,
/// the group needs `CAP_SYS_ADMIN`.
const FILE_HANDLE_GROUP_UNPRIVILEGED_SINCE: (u32, u32) = (5, 13);

/// What this process showed when `fanotify_init` was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Facts {
    /// The `Seccomp:` field of `/proc/self/status`; `None` when unreadable.
    pub seccomp_mode: Option<u32>,
    /// Whether `CAP_SYS_ADMIN` is effective; `None` when the status is unreadable.
    pub holds_sys_admin: Option<bool>,
    /// The running kernel's `(major, minor)`; `None` when unknown.
    pub kernel: Option<(u32, u32)>,
}

/// The cause of an `EPERM`, from these facts. The table:
///
/// * a filter is installed (`Seccomp:` is not `0`) → [`PermissionCause::Seccomp`],
///   whatever the capabilities and the kernel are;
/// * no filter, no `CAP_SYS_ADMIN`, and a kernel before 5.13 →
///   [`PermissionCause::Capability`];
/// * anything else, including every unknown input → `None`: the errno alone.
#[must_use]
pub fn decide(facts: Facts) -> Option<PermissionCause> {
    match (facts.seccomp_mode, facts.holds_sys_admin, facts.kernel) {
        (Some(mode), _, _) if mode != 0 => Some(PermissionCause::Seccomp),
        (Some(0), Some(false), Some(kernel)) if kernel < FILE_HANDLE_GROUP_UNPRIVILEGED_SINCE => {
            Some(PermissionCause::Capability)
        }
        _ => None,
    }
}

/// Reads this process's facts: one `/proc/self/status` read, which feeds both
/// the seccomp mode and the capability sets, and the kernel release.
#[must_use]
pub fn read_facts() -> Facts {
    let status = read_status().ok();
    let capabilities = status
        .as_deref()
        .and_then(|text| Capabilities::parse_status(text).ok());
    Facts {
        seccomp_mode: status.as_deref().and_then(parse_seccomp_mode),
        holds_sys_admin: capabilities
            .map(|caps| caps.holds(CapSet::Effective, Capability::SYS_ADMIN)),
        kernel: blastit_sys::kernel::version(),
    }
}

#[cfg(test)]
mod tests {
    use blastit_events::PermissionCause::{Capability, Seccomp};

    use super::{Facts, decide};

    const BEFORE_5_13: Option<(u32, u32)> = Some((5, 12));
    const AT_5_13: Option<(u32, u32)> = Some((5, 13));
    const KERNEL_6: Option<(u32, u32)> = Some((6, 12));

    fn facts(
        seccomp_mode: Option<u32>,
        holds_sys_admin: Option<bool>,
        kernel: Option<(u32, u32)>,
    ) -> Facts {
        Facts {
            seccomp_mode,
            holds_sys_admin,
            kernel,
        }
    }

    #[test]
    fn every_row_of_the_eperm_table_decides_its_cause() {
        // A filter is installed: that is the cause, whatever the rest says.
        assert_eq!(decide(facts(Some(2), Some(true), KERNEL_6)), Some(Seccomp));
        assert_eq!(decide(facts(Some(2), Some(false), KERNEL_6)), Some(Seccomp));
        assert_eq!(decide(facts(Some(1), None, None)), Some(Seccomp));
        // No filter, no CAP_SYS_ADMIN, a kernel that needs it: the capability.
        assert_eq!(
            decide(facts(Some(0), Some(false), BEFORE_5_13)),
            Some(Capability)
        );
        // No filter, no CAP_SYS_ADMIN, but a 6.x kernel opens the group to an
        // unprivileged caller: the capability is not the reason, so no cause.
        assert_eq!(decide(facts(Some(0), Some(false), KERNEL_6)), None);
        // The capability is held: the errno is all there is.
        assert_eq!(decide(facts(Some(0), Some(true), BEFORE_5_13)), None);
        // Anything unknown names nothing.
        assert_eq!(decide(facts(Some(0), Some(false), None)), None);
        assert_eq!(decide(facts(Some(0), None, BEFORE_5_13)), None);
        assert_eq!(decide(facts(None, Some(false), BEFORE_5_13)), None);
        assert_eq!(decide(facts(None, None, None)), None);
    }

    #[test]
    fn the_capability_row_ends_exactly_at_5_13() {
        assert_eq!(
            decide(facts(Some(0), Some(false), Some((4, 19)))),
            Some(Capability)
        );
        assert_eq!(decide(facts(Some(0), Some(false), AT_5_13)), None);
    }
}
