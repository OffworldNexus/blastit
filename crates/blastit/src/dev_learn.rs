//! `blastit dev`: the ephemeral runtime root, the startup banner, the
//! `BLASTIT_DEV_EXPOSE` guard and the `--learn` collector
//! (`docs/design/ma-lean-dx.md` §1.2, `R20`, `R22`, `R29`; `ADR-0001`,
//! `ADR-0003`).
//!
//! Everything here is *state*, not a process: stage 0 creates the root and
//! prints the banner, the supervisor in stage 1 drains `obs_fd` and removes the
//! root when it exits. Nothing in this module ever sees a credential: the
//! observation stream carries [`WireSqlObs`](blastit_dbproxy::WireSqlObs), whose
//! `sql` is already redacted by dbproxy (`R24`), and the manifest it writes holds
//! statements, not values.

mod banner;
mod exposure;
mod learn;
mod names;
mod root;

pub use banner::banner;
pub use exposure::{euid, expose_requested, exposure_error, is_loopback};
pub use learn::Learn;
pub use root::{Dev, DevRoot, RANDOM_SOURCE};

/// The `privilege` value every `blastit dev` boot reports (`R22`).
pub const PRIVILEGE: &str = "unprivileged-dev";

/// Reserved route identity for `dev --learn`'s unrouted-request fallback view
/// (`R26`, `R27`).
///
/// Valid manifest route names match `[a-z0-9][a-z0-9_-]*` (never a leading `_`),
/// and inferred route names trim leading non-`[a-z0-9]` characters, so this
/// sentinel can never collide with any declared or proposed `[[route]]`.
pub const LEARN_FALLBACK_ROUTE: &str = "_learn_fallback";

/// The variable that acknowledges exposing a non-loopback `--host` (`R22`).
pub const EXPOSE_VARIABLE: &str = "BLASTIT_DEV_EXPOSE";
