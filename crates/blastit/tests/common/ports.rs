//! The loopback ports the e2e suites hand to a child `blastit`.
//!
//! Every fixture that boots a child on a port takes it here, from one range
//! below the Linux default ephemeral range, which starts at 32768
//! (`ip_local_port_range`). A port is only probed, never held: the probe is
//! dropped before the child binds, so another process can take the port in
//! between. The boots that retry on `EADDRINUSE` say so where they boot
//! (`e2e_dev`'s `PORT_ATTEMPTS`, `check_cli::dev_serves`); a boot without such a
//! retry is exposed to that race. What this module removes is the collision the
//! old bind-port-0-then-drop helpers had: the kernel reuses a port it just
//! released, so a parallel test in the same binary could be handed a port that
//! another fixture was about to bind.
//!
//! Within one test binary the cursor is a process-local `AtomicU32`, so
//! concurrent tests never probe the same offset in one lap. Each process starts
//! its cursor at an offset derived from its pid, so two suite runs on one host
//! (several worktrees, say) begin at different points of the range instead of
//! both at the first port. They can still meet further on, and a meeting is a
//! probe that finds the port bound and moves on. Exhaustion is only reported
//! after one full lap: a call gives up once it has probed every port in the
//! range once.

use std::net::TcpListener;
use std::sync::atomic::{AtomicU32, Ordering};

/// The first port a fixture may take: `28080+`.
const FIRST_PORT: u16 = 28_080;

/// The last port a fixture may take.
const LAST_PORT: u16 = 28_999;

/// How many ports the range holds.
const SPAN: u32 = (LAST_PORT - FIRST_PORT) as u32 + 1;

/// Probes taken so far in this process; `% SPAN` turns one into a port offset.
static CURSOR: AtomicU32 = AtomicU32::new(0);

/// A port nothing listens on right now, from the range above.
pub fn free_port() -> u16 {
    let start = std::process::id() % SPAN;
    for _ in 0..SPAN {
        let probe = CURSOR.fetch_add(1, Ordering::Relaxed) % SPAN;
        let offset = (start + probe) % SPAN;
        let port =
            u16::try_from(u32::from(FIRST_PORT) + offset).expect("a port in the range fits in u16");
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
    panic!("no free port in {FIRST_PORT}..={LAST_PORT}: every port in the range is bound");
}
