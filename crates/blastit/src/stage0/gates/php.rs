use std::path::Path;

use blastit_manifest::Manifest;
use blastit_view_php::discovery::{Deployment, PhpBoot, PhpSearch, PhpShimScope, php_boot_in};

use crate::config::Config;
use crate::host::{Claim, Provenance};
use crate::stage0::current_uid;

/// `ADR-0010` §3/§4.1: the discovery gate an `entrypoint php` file is resolved
/// by, before any listener binds.
///
/// Runs in the stage-0 image and never loads anything: the `libphp` is opened,
/// `fstat`ed and read as an ELF `.dynsym` table by
/// [`blastit_view_php::discovery`] — `dlopen` happens inside a view worker,
/// never here. This function is the *configuration* half: it maps the values the
/// boot's configuration names into a [`PhpSearch`], decides whether this boot is
/// a deployment, and supplies the two provenance callbacks a deployment's gate
/// asks for.
///
/// The order is the order an operator can act on: the library (missing, a
/// directory, not an ELF, ZTS, no `php_version`, no version this boot can read)
/// and then the shim for the tuple. There is no `workers` arm: `ADR-0012` §12.3
/// removed the keyword, and the deployment's budget comes from configuration.
/// Every one of those refusals is fatal in **both** scopes: `ADR-0010` §1 gives
/// PHP one backend, so a host that cannot serve a declared `entrypoint php` file
/// gets §4.1's package sentence — in `blastit dev` and `blastit check` as much
/// as in a deployment. There is no development mode that serves a PHP route
/// another way.
#[cfg(feature = "php")]
pub(crate) fn php_boot_gate(config: &Config, manifest: &Manifest, scope: PhpShimScope) -> PhpBoot {
    // `R7`/`B2-R5` are `Production` rules (`ADR-0010` §3): a deployed boot
    // authorises every path a route uid must not be able to write, while `dev`
    // and `check` do not. That is not a convenience — the shim a developer has
    // just built lives in `target/php-sapi`, inside a checkout its own uid owns
    // and writes, so "no other uid can replace it" cannot hold there and would
    // refuse every development boot while protecting nothing: the uid that
    // could replace the shim is the uid that already runs the boot. A
    // deployment has no such coincidence — its route uids (`UID_BASE + 1000 +
    // i`) are not the uid that owns `$BLASTIT_EXEC`, the shims or
    // the `Blastfile`'s tree.
    let init_uid = current_uid();
    let objects = |what: &str, path: &Path| object_is_protected(init_uid, what, path);
    let trees = |path: &Path| tree_is_protected(init_uid, path);
    let deployment = (scope == PhpShimScope::Deployment).then(|| Deployment {
        init_uid,
        manifest_dir: config.manifest_dir.clone(),
        is_protected_object: &objects,
        is_protected_tree: &trees,
    });
    php_boot_in(
        manifest,
        &PhpSearch::new(config.libphp.clone(), config.php_shim_dir.clone(), scope),
        deployment.as_ref(),
    )
}

/// `R7`/`B2-R5`: the **object** decision a deployment boot hands the gate.
///
/// [`Provenance::check_objects`] is the whole public decision — ownership, no
/// file capabilities, and zero writable `DT_RPATH`/`DT_RUNPATH` entries — which
/// is why the gate takes a callback over it instead of re-implementing a
/// per-path test: the search-path half is private to [`crate::host`].
#[cfg(feature = "php")]
pub(super) fn object_is_protected(init_uid: u32, what: &str, path: &Path) -> Result<(), String> {
    Provenance {
        init_uid,
        objects: vec![Claim::new(what, path)],
        trees: Vec::new(),
    }
    .check_objects()
}

/// `R7`/`B2-R5`: the **tree** decision a deployment boot hands the gate.
///
/// Ownership and permissions only: a tree is read, never loaded. The gate takes
/// it as a second callback because one callback would silently drop the object
/// decision's search-path half (design §4.4 D5).
#[cfg(feature = "php")]
pub(super) fn tree_is_protected(init_uid: u32, path: &Path) -> Result<(), String> {
    Provenance {
        init_uid,
        objects: Vec::new(),
        trees: vec![Claim::new("the tree", path)],
    }
    .check_trees()
}

/// `R7`/`B2-R5`: the **deployment** half of the `entrypoint php` gate, run over one
/// manifest directory and one pair — the seam the protected suite needs.
///
/// It runs the same function a deployment boot runs, `php_boot_in` with a
/// `Deployment`, because an unprivileged test process cannot reach a deployment
/// boot at all: `caps::detect` refuses it before `Config::from_env`
/// (`LESSONS.md`). Driving [`Provenance`] directly — which the
/// protected legs also do — pins the *decision* but not the *call*: with this
/// seam deleted from `php_boot_in`, `tests/critical_php_embed.rs`'s
/// `the_deployment_gate_is_invoked_behind_its_sentence` is the leg that fails.
///
/// `Ok(())` is "the gate proceeds" — `Proceed` from the discovery *and* a
/// a file with no `entrypoint php`, which a deployment boots like any
/// other (the gate has nothing to authorise). `Err(message)` is a **refusal**:
/// the sentence the boot prints.
///
/// Not part of the published API: the only caller is the protected suite, which
/// reaches it through `blastit::host::deployment_boot_check`.
#[cfg(feature = "php")]
pub fn deployment_boot_check(
    manifest_source: &str,
    manifest_dir: &Path,
    libphp: &Path,
    shim_dir: &Path,
    uid_base: u32,
) -> Result<(), String> {
    let (manifest, _warnings) = Manifest::parse_blastfile(manifest_source, uid_base)
        .map_err(|errors| errors.to_string())?;
    let search = PhpSearch {
        libphp: Some(libphp.to_path_buf()),
        shim_dirs: vec![shim_dir.to_path_buf()],
        lib_dirs: Vec::new(),
    };
    let init_uid = current_uid();
    let objects = |what: &str, path: &Path| object_is_protected(init_uid, what, path);
    let trees = |path: &Path| tree_is_protected(init_uid, path);
    let deployment = Deployment {
        init_uid,
        manifest_dir: manifest_dir.to_path_buf(),
        is_protected_object: &objects,
        is_protected_tree: &trees,
    };
    match php_boot_in(&manifest, &search, Some(&deployment)) {
        // Nothing to authorise is not a refusal: a manifest with no PHP route
        // boots. Reporting this as an error let a caller read a
        // *proceeding* manifest as a refused one, the confusion this seam
        // exists to prevent.
        PhpBoot::Proceed(_) | PhpBoot::Absent => Ok(()),
        PhpBoot::Refused(message) => Err(message),
    }
}
