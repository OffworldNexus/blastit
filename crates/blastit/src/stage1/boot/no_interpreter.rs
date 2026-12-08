//! Supervision for a build with no interpreter: the roles `init` forked are the
//! only ones it can serve.

use crate::logs::Emitter;
use crate::stage1::serve::{
    announce_ready, boot_and_seed_reload, gate_start_error, supervisor_parts,
};
use crate::supervise::Supervisor;

use super::Serving;

/// Supervises the forked roles in a build that carries no interpreter
/// Never returns.
///
/// Nothing here can start a WSGI view: [`crate::stage0::no_python_support`]
/// refused every route that would need one before a listener was bound. It can
/// and does serve `entrypoint php` (the standalone artifact's default feature
/// set is `php,static`), which is why this path boots the same live-reload
/// watcher a WSGI `dev` boot does: a PHP worker needs no
/// interpreter to fork, and a save is served by repinning the entry, not by
/// re-execing an image.
///
/// The reload **cycle** is the same one a WSGI build runs: the supervisor gets
/// the cycle's adoption fields from [`supervisor_parts`], so a save of the
/// `Blastfile` re-execs stage 1 here too.
///
/// A `SPAWN` for a slot this build cannot fork is still a protocol violation,
/// and [`Supervisor`] fails the boot on it rather than ignoring it.
pub(super) fn serve_without_interpreter(emitter: &Emitter, mut serving: Serving) -> ! {
    // The same construction, PHP boot-file seeding, marking pass, boot line and
    // §4.6 step 7 `reconcile` a WSGI `dev` boot runs: a PHP worker
    // needs no interpreter, so this build reloads saves the same way. The no-op
    // `between` is the one difference — there is no `preload` import here.
    let (reload, ()) = boot_and_seed_reload(emitter, &serving, |_| ());
    gate_start_error(emitter, &mut serving, reload.is_some());
    announce_ready(emitter, &serving);
    let mut supervisor = Supervisor::new(supervisor_parts(serving, reload), emitter);
    supervisor.run()
}
