//! Supervision for a build with no interpreter: the roles `init` forked are the
//! only ones it can serve.

use crate::logs::Emitter;
use crate::stage1::emit_ready;
use crate::stage1::serve::boot_and_seed_reload;
use crate::supervise::{Parts, Supervisor};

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
/// A `SPAWN` for a slot this build cannot fork is still a protocol violation,
/// and [`Supervisor`] fails the boot on it rather than ignoring it.
pub(super) fn serve_without_interpreter(emitter: &Emitter, serving: Serving) -> ! {
    // The same construction, PHP boot-file seeding, marking pass, boot line and
    // §4.6 step 7 `reconcile` a WSGI `dev` boot runs: a PHP worker
    // needs no interpreter, so this build reloads saves the same way. The no-op
    // `between` is the one difference — there is no `preload` import here.
    let (reload, ()) = boot_and_seed_reload(emitter, &serving, |_| ());
    emit_ready(emitter, &serving.config, serving.declared_routes);
    let mut supervisor = Supervisor::new(
        Parts {
            cfg: serving.config,
            limits: serving.limits,
            routes: serving.routes,
            #[cfg(feature = "php")]
            php: serving.php,
            #[cfg(feature = "node")]
            node: serving.node,
            egress: serving.egress,
            plans: serving.plans,
            #[cfg(not(feature = "python"))]
            _runtime: std::marker::PhantomData,
            ctl: serving.ctl,
            signals: serving.signals,
            mask: serving.mask,
            components: serving.components,
            py_fds: serving.py_fds,
            dev: serving.dev,
            learn: serving.learn,
            reload,
            reload_source: None,
            chan: None,
            policy: None,
            learn_fds: None,
            boot_pairs: serving.boot_pairs,
        },
        emitter,
    );
    supervisor.run()
}
