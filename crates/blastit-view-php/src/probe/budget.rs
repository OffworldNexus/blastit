//! What a boot's `entrypoint php` probe child may spend, and the refusal that
//! names the limit that ended it (`ADR-0010` §3).

use std::time::Duration;

use blastit_sys::Pid;

/// What a probe child may spend before the boot refuses it (`ADR-0010` §3).
///
/// The probe asks "does this pair load", and loading costs CPU time that does
/// not depend on the host: a busy host or a cold page cache stretches the
/// *wall* time five- to a hundred-fold while the child's CPU time stays flat.
/// So the knob is a **CPU budget**, which the parent reads from
/// `/proc/<pid>/stat`; wall time is only the backstop for a child that burns
/// nothing because it sleeps or blocks forever.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProbeBudget {
    cpu: Duration,
    wall: Duration,
}

impl ProbeBudget {
    /// The wall backstop is this many times the CPU budget…
    const WALL_FACTOR: u32 = 6;
    /// …and never less than this.
    const WALL_FLOOR: Duration = Duration::from_secs(30);

    /// A budget of `cpu` CPU time, with the wall backstop
    /// `max(6 x cpu, 30 s)`.
    #[must_use]
    pub fn new(cpu: Duration) -> Self {
        Self {
            cpu,
            wall: cpu.saturating_mul(Self::WALL_FACTOR).max(Self::WALL_FLOOR),
        }
    }

    /// The same CPU budget with an explicit wall backstop: the typed way a
    /// caller (a lab test that must not sleep 30 s) states it.
    #[must_use]
    pub const fn with_wall(self, wall: Duration) -> Self {
        Self { wall, ..self }
    }

    /// The CPU budget.
    #[must_use]
    pub const fn cpu(self) -> Duration {
        self.cpu
    }

    /// The wall backstop.
    #[must_use]
    pub const fn wall(self) -> Duration {
        self.wall
    }
}

/// The refusal for a child that outlived its wall backstop: which limit tripped,
/// and what the child did with the time it had. `used` is `None` when `/proc`
/// cannot say how much CPU the child used.
pub(super) fn wall_refusal(pid: Pid, budget: ProbeBudget, used: Option<Duration>) -> String {
    let wall = budget.wall().as_millis();
    let cpu = budget.cpu().as_millis();
    match used {
        Some(used) => format!(
            "the probe child (pid {pid}) did not load `libphp` and its shim within {wall} ms of \
             wall time while using {} ms of CPU, under its {cpu} ms CPU budget, so it was \
             killed. It is blocked, not busy: check that the PHP install and its `php.ini` are \
             on a responsive disk, or raise BLASTIT_PROBE_TIMEOUT_MS (a CPU budget; the wall \
             limit is the larger of 6 times that budget and 30000 ms).",
            used.as_millis()
        ),
        None => format!(
            "the probe child (pid {pid}) did not load `libphp` and its shim within {wall} ms of \
             wall time and its CPU use could not be read from /proc, so it was killed; raise \
             BLASTIT_PROBE_TIMEOUT_MS only if this host needs more CPU to start PHP (a CPU \
             budget; the wall limit is the larger of 6 times that budget and 30000 ms)."
        ),
    }
}
