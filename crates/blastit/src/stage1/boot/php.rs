//! The embedded-PHP side of a boot (`ADR-0010`, `ADR-0015`): the bindings each
//! NTS `libphp` worker is forked with, the concurrency a bound route is given,
//! and the contained probe child that proves they load before anything listens.

use blastit_manifest::Manifest;
use blastit_scheduler::RouteInfo;

use crate::config::Config;
use crate::dev_learn::Dev;
use crate::logs::Emitter;
use crate::py::PyForkHooks;
use crate::stage1::ViewChildPlans;
use crate::stage1::adopt::ProbeLimits;
use crate::stage1::fail;
use crate::stage1::spawn::{emit_php_runtime, php_max_body_bytes, php_max_requests, php_slots};

/// The PHP slots and bindings one boot pinned: what `boot_bindings` verified and
/// what the probe checks.
pub(super) struct PhpPins {
    /// One entry per view slot: the PHP slot the binding was built from.
    pub(super) slots: Vec<Option<blastit_view_php::PhpSlot>>,
    /// One entry per view slot: the embedded-PHP worker it forks, or `None` for a
    /// WSGI view (`ADR-0010` §1).
    pub(super) bindings: Vec<Option<blastit_view_php::PhpBinding>>,
}

/// Builds the PHP slots, pins their bindings and gives each bound route the
/// concurrency its provider has.
pub(super) fn bind_php(
    emitter: &Emitter,
    config: &Config,
    manifest: &Manifest,
    routes: &mut [RouteInfo],
    plans: &ViewChildPlans,
    dev: Option<&Dev>,
) -> PhpPins {
    // `ADR-0010` §3: stage 1 re-opens the NTS `libphp` and the shim stage 0
    // inspected, asserts `(st_dev, st_ino)` against that record, renders the INI
    // lockdown once and holds the descriptors every PHP worker is forked with.
    // A file that moved between the two stages is refused here — before the
    // listener binds — never by a worker that loads something nobody inspected.
    // A host with no usable library never reaches stage 1: stage 0 refused it.
    //
    // The two values travel as data (`PhpSlot`s), because a view
    // crate may not name this module's `Config` or the scheduler's `RouteInfo`
    // (`view-crates-architecture` §4.4 D2). The slots are keyed by **view
    // slot**, so a `--learn` boot's fallback slot 0 keeps its numbering.
    #[cfg(feature = "php")]
    let php_slots = match php_slots(config, manifest, routes, plans, dev) {
        Ok(slots) => slots,
        Err(message) => fail(emitter, dev, &message),
    };
    #[cfg(feature = "php")]
    let php = match blastit_view_php::pinning::boot_bindings(
        manifest,
        &php_slots,
        config.php.as_ref(),
        &config.manifest_dir,
        blastit_view_php::PhpBootLimits {
            request_timeout: config.request_timeout,
            max_requests: php_max_requests(config),
            max_body_bytes: php_max_body_bytes(config),
        },
        crate::stage0::current_uid(),
    ) {
        Ok(bindings) => bindings,
        Err(message) => fail(emitter, dev, &message),
    };
    // `ADR-0015` decision 1 and 9: the composition root writes the provider's
    // concurrency shape as boot data. An NTS `libphp` runs **one** request per
    // process (`max_inflight() == 1`), so a route whose binding slot is bound —
    // the same datum `spawn_now` reads — may own a pool and admits one request
    // per worker; the scheduler then forks one worker per concurrent request
    // under `BLASTIT_MAX_WORKERS` and the memory-derived cap. A route with no
    // binding (a WSGI view, or the `--learn` fallback slot) keeps the threaded
    // default. The slots are built from this same `routes`, so index alignment
    // is what the binding vector promises.
    //
    #[cfg(feature = "php")]
    for (index, route) in routes.iter_mut().enumerate() {
        if php.get(index).is_some_and(Option::is_some) {
            route.per_process_cap = Some(1); // the provider's max_inflight(), as data
            route.process_pool = true; // one request per process ⇒ a pool
        }
    }
    PhpPins {
        slots: php_slots,
        bindings: php,
    }
}

/// The probe's limits as the view crate's budget: the CPU budget, with the wall
/// backstop the document stated, or the derived `max(6 x budget, 30 s)`.
fn probe_budget(limits: ProbeLimits) -> blastit_view_php::ProbeBudget {
    let budget = blastit_view_php::ProbeBudget::new(limits.cpu);
    limits.wall.map_or(budget, |wall| budget.with_wall(wall))
}

/// Proves the pinned pair loads, and its `worker_init` runs, before anything
/// listens (`ADR-0010` §3).
pub(super) fn probe_php(
    emitter: &Emitter,
    config: &Config,
    dev: Option<&Dev>,
    pins: &PhpPins,
    limits: ProbeLimits,
    hooks: Option<PyForkHooks<'_>>,
) {
    // `ADR-0010` §3: a contained probe child per `entrypoint php` file loads the
    // pair stage 0 inspected and starts the module **before** anything listens.
    // A shim that will not load, an ABI this build does not speak, a minor that
    // disagrees with the library, or a `worker_init` that hangs is this boot's
    // `exit 1` with §4.1's sentence — never a worker's first request. The
    // `dlopen` happens below the fork; no `libphp` symbol is reachable here.
    #[cfg(feature = "php")]
    match blastit_view_php::probe::probe_bindings(
        blastit_view_php::PhpProbeBoot {
            slots: &pins.slots,
            bindings: &pins.bindings,
            limits: blastit_sys::Rlimits {
                nproc: (dev.is_none()).then(|| {
                    config
                        .view_worker_cap()
                        .saturating_add(blastit_view_php::spawn::VIEW_PROCESS_MARGIN)
                        as u64
                }),
                nofile: Some(blastit_view_php::spawn::VIEW_NOFILE),
                core_zero: true,
            },
            libphp: config.php.as_ref(),
            budget: probe_budget(limits),
            protocol: if hooks.is_some() {
                blastit_view::spawn::ForkProtocol::InterpreterLive
            } else {
                blastit_view::spawn::ForkProtocol::NoInterpreter
            },
        },
        &|protocol| crate::forking::fork_for(protocol, hooks),
    ) {
        Ok(report) => emit_php_runtime(emitter, config, report),
        Err(message) => fail(emitter, dev, &message),
    }
}
