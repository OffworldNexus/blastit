//! How blastit was installed, and therefore how it starts itself again
//! (§2.1, §4).
//!
//! Every stage after stage 0 is a new program image: the `execve` barrier that
//! hides the real credentials also means blastit has to be able to name itself.
//! This module is the whole of that knowledge, and it is the only thing the
//! packaging changes:
//!
//! * the **binary** re-executes `/proc/self/exe`, exactly as §4 describes;
//! * a **wheel install** starts no interpreter at all: `blastit.__main__` hands
//!   the command line to the universal binary the wheel ships at
//!   `blastit/_bin/blastit`. One `py3-none-*` artifact serves
//!   every CPython `>=3.12`, and the Python side never hosts stage 1.
//!
//! dbproxy holds the real credentials (§2.2), so it never runs an interpreter:
//! stage 0 `execve`s this same binary again with `--role=dbproxy` and an empty
//! environment.
//!
//! # D6: the file with the capabilities is never the file a child runs
//!
//! A rootless [`crate::Host`] is started from a file that carries the boot's
//! capabilities (B1, B2), and that file must be **init's alone**:
//!
//! * a child's bounding set is empty by the time it execs anything, and the
//!   kernel refuses to `execve` a file with file capabilities when the file's
//!   permitted set cannot be honoured — `EPERM`, "insufficient to execute
//!   correctly". So `--role=dbproxy` cannot be `/proc/self/exe` when that is the
//!   capable file: `BLASTIT_EXEC` names the capability-free copy for a
//!   standalone install;
//! * every other process of the same uid — an operator's `python manage.py`,
//!   a second `manage.py`, anything a deployment runs next to the server — must
//!   not find the capabilities either, which is why the capable file is a
//!   *dedicated copy* with mode `0500` owned by the uid init runs as, and the
//!   shared interpreter or binary stays capability-free.
//!
//! [`placement`] decides that, and refuses the two deployments that cannot
//! work, naming the file to fix.
mod capable;
mod elf;
mod facts;
mod install;
mod provenance;

pub use capable::placement;
pub use elf::dynamic_search_paths;
pub use facts::{
    Facts, caps_from_errno, facts_of, has_file_caps, plain_is_protected, protected, same_file,
};
pub use install::{FILE_NOUN, Host, Placement, Reexec};
pub use provenance::{Claim, Provenance};

/// The environment variable that names a standalone install's capability-free
/// binary (D6/B2).
///
/// Read by the standalone binary only; a wheel `execve`s the same
/// `blastit/_bin/blastit` image it was started from.
pub const EXEC: &str = "BLASTIT_EXEC";

/// `R7`/`B2-R5`: the **deployment** half of the `[route.php]` gate, for the
/// protected suite.
///
/// `stage0` is a private module, so `tests/critical_php_embed.rs` cannot call
/// `stage0::php_boot_in`; this re-export is the seam that runs the *same*
/// function a deployment boot runs, with a `Deployment`. Without it a leg can
/// only drive [`Provenance`] — the decision — so deleting the call *inside*
/// `php_boot_in` would leave the protected tier green, which is the defect this
/// seam closes.
///
/// Hidden because it is not part of the published API: a `dev`/`check` boot
/// never passes a deployment, and an unprivileged process cannot reach a
/// `Production` boot at all (`LESSONS.md`), so no other caller can
/// exist. It lives in `host` because [`Provenance`] is the decision it applies.
// A build without the `php` feature has no gate to expose: the deployable form
// of it refuses an `entrypoint php` with one sentence instead
// (`stage0::no_php_support`, `R13`).
#[cfg(feature = "php")]
#[doc(hidden)]
pub use crate::stage0::deployment_boot_check;
