use std::path::Path;

use blastit_events::{Component, Event, EventKind, Runtime};
use blastit_manifest::{Manifest, UidLayout};

use crate::config::Config;
use crate::logs::Emitter;

use super::current_uid;

#[cfg(feature = "php")]
mod php;
#[cfg(any(feature = "php", feature = "node"))]
mod provenance;
#[cfg(feature = "php")]
pub use php::deployment_boot_check;
#[cfg(feature = "php")]
pub(crate) use php::php_boot_gate;
#[cfg(feature = "node")]
mod node;
#[cfg(feature = "node")]
pub(crate) use node::node_refusal;

/// Which caller asks the Node gate, so each one finds the binary and checks the
/// build as `ADR-0018` §4 and §6 say: `blastit` searches the fixed directories,
/// `dev` and `check` search `PATH`, and only the two deployment-like callers
/// check that the prebuilt entry is not older than its sources.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NodeScope {
    /// `blastit`: fixed directories for `node`, and a fresh prebuilt entry.
    Deployment,
    /// `blastit dev`: `PATH` for `node`. The entry is Vite's to build, so it is
    /// not checked here.
    Development,
    /// `blastit check`: `PATH` for `node`, and a fresh prebuilt entry.
    Check,
}

/// What the Node gate resolved for a boot or a `check`: the handoff stage 0 keeps,
/// and the one advisory line `dev` and `check` print for a pinned file that
/// production would refuse on its mode alone (`R7`).
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct NodeGate {
    /// The binary and the shim; `None` for a manifest with no Node view.
    pub(crate) handoff: Option<crate::config::NodeHandoff>,
    /// Names each such file, its mode and the `chmod go-w` that fixes it.
    pub(crate) advisory: Option<String>,
}

/// `ADR-0018` §4, §6: the gate a build without the `node` feature answers with.
///
/// One sentence, naming the build that has the backend, so a `--no-default-features`
/// build refuses a Node manifest before anything else happens.
#[cfg(not(feature = "node"))]
pub(crate) fn node_refusal(
    _config: &Config,
    manifest: &Manifest,
    _scope: NodeScope,
) -> Result<NodeGate, String> {
    match manifest.node() {
        None => Ok(NodeGate::default()),
        Some(node) => Err(format!(
            "entrypoint node {:?}: this build has no Node support (built without feature \
             \"node\"), so it cannot run a Node view; build with the node feature, or remove \
             the entrypoint from the Blastfile",
            node.entry
        )),
    }
}

/// The half of `R13`'s app rule that every caller owns: an all-static manifest
/// needs no `app`, and a `BLASTIT_APP` that names one there is refused rather
/// than ignored.
///
/// Every route answers from the filesystem before an app could run, so the
/// setting can never take effect; a boot or a `check` that silently dropped it
/// would leave its operator believing an app was serving. The message names the
/// variable, never its value. `check` takes *only* this half — see
/// [`app_rule`] — because `blastit check` never demanded an `app`: the suite's
/// own configuration supplies the WSGI callable.
pub(crate) fn static_app_refusal(config: &Config, manifest: &Manifest) -> Option<String> {
    (is_static_only(manifest) && config.app.is_some()).then(|| {
        "BLASTIT_APP: the file serves static mounts and no views, so no app can run: \
         unset BLASTIT_APP, or declare a view"
            .to_string()
    })
}

/// True when the file declares nothing but static mounts: no callable, no front
/// controller and no view (`static "/" { root "public" }` is the whole file).
///
/// This is [`Manifest::is_all_static`] and nothing else: §9.5 answers the
/// question once, over mounts and views, and the boot asks the model's answer
/// rather than keeping a second reading that could drift from it.
pub(crate) fn is_static_only(manifest: &Manifest) -> bool {
    manifest.is_all_static()
}

/// True when every request is answered by one of the file's own executors: the
/// one `entrypoint php` front controller, or a static mount.
///
/// This is [`Manifest::can_boot_without_app`] and nothing else (§9.5, §12.2):
/// an `entrypoint php` no view reaches is the `EntrypointNotReached` warning,
/// never a missing `BLASTIT_APP`. A WSGI view with no mount and no front
/// controller is the case that still needs the callable.
pub(crate) fn runs_own_executors(manifest: &Manifest) -> bool {
    manifest.can_boot_without_app()
}

/// `R13`: the app rule a **boot** refuses with (`blastit`, `blastit dev`).
///
/// Both halves: a `BLASTIT_APP` no route could reach is refused
/// ([`static_app_refusal`]), and a manifest whose views do **not** all run on an
/// executor of the file's own needs a callable to forward to. The second half
/// asks [`runs_own_executors`] — "every request is answered by the front
/// controller or a mount" — rather than "every view needs an app": an
/// `entrypoint php` file is its own executor, so the *rule* demands no `app` for
/// a PHP-only manifest (`ADR-0010` §2); what such a boot needs instead is a
/// usable NTS `libphp`, and [`php_boot_gate`] is what refuses a host that has
/// none.
/// `blastit check` must not take the second half — a suite brings its own
/// `app` — so it calls [`static_app_refusal`] directly.
pub(crate) fn app_rule(config: &Config, manifest: &Manifest) -> Result<(), String> {
    if let Some(message) = static_app_refusal(config, manifest) {
        return Err(message);
    }
    if !runs_own_executors(manifest) && config.app.is_none() {
        return Err("BLASTIT_APP: the WSGI callable (`module:attribute`) is required".to_string());
    }
    Ok(())
}

/// `ADR-0018` point 6, #520: whether `blastit dev` serves this file's views through Vite with
/// no entry. The file declares views and no `entrypoint` (Node, PHP or Python), and no app
/// (the Blastfile's `app` or `BLASTIT_APP`), and the project has Vite. A build without the
/// `node` feature never does: it has no Node view to serve them.
pub(crate) fn entryless_vite(config: &Config, manifest: &Manifest) -> bool {
    cfg!(feature = "node")
        && manifest.node().is_none()
        && manifest.php().is_none()
        && !manifest.routes().is_empty()
        && config.app.is_none()
        && manifest.app().is_none()
        && vite_project(&config.manifest_dir)
}

/// Whether the project has Vite installed beside its `Blastfile`, and something for Vite to
/// serve: a `vite.config.*`, or an `index.html` in the root, which a client app with no config
/// still has (`ADR-0018` point 6, #520). The version is the bootstrap's to check (it names the
/// version it found), so this asks only for the files.
pub(crate) fn vite_project(project: &Path) -> bool {
    const CONFIGS: [&str; 6] = ["js", "mjs", "cjs", "ts", "mts", "cts"];
    project.join("node_modules/vite/package.json").is_file()
        && (project.join("index.html").is_file()
            || CONFIGS
                .iter()
                .any(|ext| project.join(format!("vite.config.{ext}")).is_file()))
}

/// `ADR-0011` (superseding `ADR-0006` decision 3): the ingress gate the
/// **production** path refuses with.
///
/// `body = "raw"` is the one ingress declaration nothing gates at run time —
/// `plan_body` streams the bytes into the application's own parser unchanged —
/// so the acknowledgement in the manifest is the whole of the decision, and an
/// unacknowledged one is a boot refusal naming the route and the key, before any
/// listener is bound. The rule is a sibling of [`app_rule`] rather than part of
/// it because only the serve path takes it: `blastit dev` is the local
/// single-uid simulation and keeps `ManifestWarning::RawIngress` (emitted with
/// the rest of the boot's warnings), and `blastit check` keeps the `raw_ingress`
/// finding so CI reports the same rule before anyone deploys.
///
/// Stage 1 calls this too, immediately after its own `parse_blastfile` of the
/// file: the configuration document carries the manifest's *path*, not a digest
/// of what stage 0 approved, so the re-read is a real checkpoint and not
/// belt-and-braces.
pub(crate) fn raw_ingress_gate(manifest: &Manifest) -> Result<(), String> {
    let refusals = manifest.raw_ingress_refusals();
    if refusals.is_empty() {
        Ok(())
    } else {
        Err(refusals.join("\n"))
    }
}

/// The serve path's manifest gates, as a value [`super::sockets::bind_view_sockets`]
/// will not accept any other way.
///
/// [`ServeGates::clear`] is the only constructor and it *is*
/// [`super::gates::raw_ingress_gate`], and [`super::sockets::bind_view_sockets`] takes `&ServeGates`, so no
/// boot can bind a view socket without the gate having passed first in this
/// process — and removing the call site is a compile error rather than a silent
/// fail-open. An unprivileged `cargo test` cannot run stage 0 past
/// [`blastit_sys::caps::detect`], so the type is what carries the witness
/// (`crates/blastit/tests/critical_raw_ingress.rs` measures the rest).
///
/// Crate-private on purpose, which is stronger than a `#[doc(hidden)] pub` seam:
/// nothing outside this crate can hold the proof or mint one, so the ordering
/// holds for every caller for as long as the crate compiles. What a privileged
/// run is still the only witness for is stage 0's *own* refusal message (the
/// gate's one home is unit-tested, and the refusal's process behaviour is
/// measured through stage 1's re-read of the same file).
pub(crate) struct ServeGates {
    /// Uninhabited outside this module: [`ServeGates::clear`] is the only way in.
    _private: (),
}

impl ServeGates {
    /// Runs the serve path's manifest gates and returns the proof they passed.
    pub(super) fn clear(manifest: &Manifest) -> Result<Self, String> {
        raw_ingress_gate(manifest)?;
        Ok(Self { _private: () })
    }
}

/// `ADR-0009` §5: what a build with no Python support cannot serve, and the
/// sentence that names the artifact which can.
///
/// A build with `python` off — the standalone archive of `ADR-0010` §4 — has no
/// interpreter in any role, so a manifest that needs one is refused **here, in
/// stage 0, before a listener is bound**, rather than at the first request or at
/// a fork that has already happened. The rule this replaces is
/// [`app_rule`]'s "the WSGI callable is required": on this build setting
/// `BLASTIT_APP` cannot help, so telling the operator to set it would send them
/// the wrong way.
///
/// An all-static manifest needs no interpreter at all and is left to
/// [`static_app_refusal`], which keeps its `BLASTIT_APP`-on-a-static-tree
/// sentence in both builds. So does an `entrypoint php` file: it runs in a `view`
/// worker with no interpreter anywhere near it, so this gate returns `None`
/// for a PHP-only manifest — [`php_boot_gate`] is the separate
/// gate that refuses such a boot when the host has no usable NTS `libphp`, and
/// it must not be mistaken for this one.
///
/// An external-PHP key needs no sentence here: the parser
/// refuses it as an unknown key before a boot gets this far.
#[cfg(not(feature = "python"))]
pub(crate) fn no_python_support(
    config: &Config,
    manifest: &Manifest,
    learn: bool,
) -> Option<String> {
    const INSTALL: &str = "install the Python package: uv add blastit";
    if learn {
        return Some(format!(
            "dev --learn: this build has no Python support (built without feature \
             \"python\") and --learn needs the interpreter for its gate; {INSTALL}, or \
             run a build with --features python"
        ));
    }
    // `#520`: a `blastit dev` Vite view with no entry needs no interpreter: its views are Node's.
    if runs_own_executors(manifest) || config.node_entryless {
        return None;
    }
    if let Some(app) = config.app.as_deref() {
        return Some(format!(
            "BLASTIT_APP ({app}): this build has no Python support (built without feature \
             \"python\"), so it cannot import a WSGI application; {INSTALL}"
        ));
    }
    // The first view no mount or front controller answers: a static mount and an
    // `entrypoint php` both answer without an interpreter, so only a view that
    // nothing else reaches is a WSGI view this build cannot fork.
    let route = manifest
        .routes()
        .first()
        .filter(|_| manifest.php().is_none() && manifest.mounts().is_empty())?;
    Some(format!(
        "view {:?}: this build has no Python support (built without feature \"python\"), \
         and the view is reached by no `static` mount and no `entrypoint php`, so it needs a \
         runtime this build does not carry; {INSTALL}, or declare a `static` mount or an \
         `entrypoint php`",
        route.name()
    ))
}

/// `R13`: the sentence a build without the `php` feature refuses an
/// `entrypoint php` manifest with.
///
/// One line, naming the build that has the backend, and never a link failure: a
/// `--no-default-features` build compiles, and a file that asks for a PHP route
/// is refused here — the same shape [`no_python_support`] has for the WSGI half.
#[cfg(not(feature = "php"))]
pub(crate) fn no_php_support(manifest: &Manifest) -> Option<String> {
    manifest.php().map(|php| {
        format!(
            "entrypoint php {:?}: this build has no PHP support (built without feature \
             \"php\"), so it cannot embed libphp; build with the php feature, or remove the \
             entrypoint from the Blastfile",
            php.entry
        )
    })
}

/// §8.1's `runtime` line for a boot whose entrypoint is **not** PHP.
///
/// PHP's own line is emitted by the probe below the fork
/// ([`blastit_view_php::probe::probe_bindings`]): only a process that ran
/// `php_module_startup` can report the `php.ini` PHP actually opened, and a path
/// derived here from `PHPRC`, the cwd or `PHP_CONFIG_FILE_PATH` would be a
/// guess. The other two shapes are stage 0's to name, because it is the first
/// place that knows which of them the file resolved to.
///
/// `config.php` is `Some` only when the discovery gate resolved a library, and
/// `config.app` covers both `entrypoint python` (the model fills it from the
/// file when `BLASTIT_APP` is unset) and a `BLASTIT_APP` on a view. Neither set
/// means static mounts and no language runtime — including an `entrypoint php`
/// that no view reaches, which loads nothing and is already warned about.
///
/// A build that embeds CPython in stage 1 (`cargo` development builds, where
/// `interpreter` is `false`) has no interpreter *here*: the facts exist one
/// stage later, and inventing a version would be worse than saying nothing.
pub(super) fn emit_runtime(emitter: &Emitter, config: &Config, python: Option<(&str, &str)>) {
    // A build without the `php` feature has no record to ask: no manifest that
    // reaches this point declares one (the gate refuses it first), so "no PHP
    // entrypoint" is the answer that cannot invent a line.
    #[cfg(feature = "php")]
    let entrypoint_php = config.php.is_some();
    #[cfg(not(feature = "php"))]
    let entrypoint_php = false;
    // A standalone `entrypoint python` boot has no interpreter in *this*
    // process, so [`runtime_shape`] honestly says nothing — but stage 0
    // discovered the interpreter the project will run on, and that pair is
    // exactly what the line exists to name (design §2.4).
    let runtime = runtime_shape(entrypoint_php, config.app.is_some()).or_else(|| {
        python.map(|(version, environment)| {
            Runtime::python(version.to_string(), environment.to_string())
        })
    });
    if let Some(runtime) = runtime {
        emitter.emit(&Event::now(Component::Init, EventKind::Runtime(runtime)));
    }
}

/// The decision table behind [`emit_runtime`], as a value: which shape a boot
/// resolved, or `None` when the line is not this stage's to emit.
///
/// The three inputs are what actually decides it — a resolved library, a
/// callable, and an interpreter live in *this* process — so the table is one
/// testable function rather than three conditions spread over two boot paths.
pub(super) fn runtime_shape(entrypoint_php: bool, has_app: bool) -> Option<Runtime> {
    if entrypoint_php {
        // The probe reports it, after `php_module_startup`
        // (`blastit_view_php::probe`).
        return None;
    }
    if has_app {
        // The `runtime` line is stage 1's now: the shim's `init_paths` answer
        // carries `sys.version`, which is the only honest source for it once the
        // interpreter is `dlopen`ed (design §1.2.1). Stage 0 links no
        // interpreter and may not execute one (§7 `R3`).
        None
    } else {
        Some(Runtime::Static)
    }
}

/// `R13` step 5: the first declared static root the responder's uid could not
/// read, as the sentence a boot refuses with.
///
/// `probe` is the scheduler's uid in production — the process that answers every
/// static request — and the caller's in `dev` and `check`, where the prober *is*
/// the responder. The scheduler's own `StaticRoot::open` stays the final
/// authority; this exists so a deployment whose `0750` build output the
/// scheduler cannot read is refused before a listener is bound, rather than
/// serving a tree only some identities can see.
pub(crate) fn static_root_permission(
    manifest: &Manifest,
    manifest_dir: &Path,
    probe: u32,
) -> Option<String> {
    // `dev` and `check`: the prober *is* the responder, and an unprivileged
    // process may not call `setgroups(2)`, so the dropped-to probe cannot
    // answer at all and `visibility::unreadable` falls back to reading mode
    // bits as a *foreign* uid would — which refuses an ordinary `$HOME`
    // (0700, owned by the caller) over a perfectly readable `public/`. Ask the
    // kernel here instead, in this process's own identity: the same `read_dir`
    // the responder's `O_PATH|O_DIRECTORY` open performs.
    if probe == current_uid() {
        return manifest
            .static_roots(manifest_dir)
            .into_iter()
            .find(|(_, path)| !listable(path))
            .map(|(index, _)| static_root_refusal(manifest, index));
    }
    let dropped = crate::visibility::DroppedTo {
        uids: std::collections::BTreeSet::from([probe]),
        probe,
    };
    for (index, path) in manifest.static_roots(manifest_dir) {
        // Stage 0 runs no interpreter (the universal binary starts none), so the
        // probe's forks carry no CPython protocol.
        let refused =
            match crate::visibility::unreadable(std::slice::from_ref(&path), &dropped, None) {
                Ok(None) => false,
                // A probe that could not answer is refused rather than assumed
                // fine: a root nobody proved readable is one nobody serves.
                Ok(Some(_)) | Err(_) => true,
            };
        if refused {
            return Some(static_root_refusal(manifest, index));
        }
    }
    None
}

/// Whether this process can list `path`: a root the responder cannot open is
/// one it cannot serve, and an `O_PATH|O_DIRECTORY` open needs exactly what a
/// directory listing needs on the directory and `x` on every ancestor.
pub(super) fn listable(path: &Path) -> bool {
    match std::fs::read_dir(path) {
        Ok(mut entries) => !matches!(entries.next(), Some(Err(_))),
        Err(_) => false,
    }
}

/// The declared root, as written, in the sentence a boot refuses with.
///
/// `index` is a **mount** index (§9.6), which is what `static_roots` returns.
pub(super) fn static_root_refusal(manifest: &Manifest, index: usize) -> String {
    let root = manifest
        .mounts()
        .get(index)
        .map_or_else(String::new, |mount| mount.policy.root.clone());
    format!("static root {root:?}: permission denied")
}

/// Which layout process, if any, already runs under `uid` (D6).
///
/// Pure, so the collision check is a unit test rather than a deployment
/// surprise. A rootless `init` runs as an ordinary uid, and the layout hands
/// every other process its own uid out of the same space; if init's uid *is* one
/// of them, the process that was supposed to be sandboxed under it shares init's
/// identity — it could read init's private state, and a `setuid` back to that
/// uid would be no change at all. `None` means the uid is free.
pub(super) fn layout_collision(
    manifest: &Manifest,
    layout: &UidLayout,
    uid: u32,
) -> Option<String> {
    if uid == layout.http() {
        return Some("the http process".to_string());
    }
    if uid == layout.scheduler() {
        return Some("the scheduler".to_string());
    }
    if uid == layout.dbproxy() {
        return Some("dbproxy".to_string());
    }
    manifest
        .routes()
        .iter()
        .enumerate()
        .find(|(index, _)| layout.view(*index) == uid)
        .map(|(_, route)| format!("route `{}`", route.name()))
}
