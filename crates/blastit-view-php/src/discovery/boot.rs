//! The boot's answer to `entrypoint php` (`ADR-0010` §3): [`PhpBoot`], the
//! deployment's provenance gate ([`Deployment`], [`deployment_refusal`]), and the
//! [`PhpRuntime`] record stage 1 re-opens.

use std::path::{Path, PathBuf};

use blastit_manifest::Manifest;

use super::refusal::{php_refusal_message, present_refusal};
use super::resolve::discover_php;
use super::search::PhpSearch;
use super::version::PhpVersion;

/// What a boot's `entrypoint php` gate says before a listener may bind.
#[derive(Debug)]
pub enum PhpBoot {
    /// No file declares `entrypoint php`: nothing to discover.
    Absent,
    /// The host can embed PHP: this is the NTS `libphp` and the shim every PHP
    /// route's worker will load, recorded as `(path, st_dev, st_ino)` so stage 1
    /// re-opens exactly these files (`ADR-0010` §3).
    Proceed(PhpRuntime),
    /// The host cannot embed PHP: the sentence names the route, the package,
    /// `BLASTIT_LIBPHP` and — when it is known — the `(PHP X.Y, <arch>-<libc>)`
    /// tuple.
    Refused(String),
}

impl PhpBoot {
    /// The sentence this gate refuses with, or `None` when it proceeds.
    ///
    /// Public because the composition root's own cases (and `check`'s) read the
    /// sentence as a value: a gate that answers "refused" without a sentence an
    /// operator can act on is a defect, and this is how they notice.
    #[must_use]
    pub fn refusal(&self) -> Option<&str> {
        match self {
            Self::Absent | Self::Proceed(_) => None,
            Self::Refused(message) => Some(message),
        }
    }
}

/// What a **deployment** boot checks that `dev` and `check` do not: the uid that
/// must own every path, the directory the manifest was read from, and the two
/// provenance decisions (`ADR-0010` §3, design `R7`/`B2-R5`, §4.4 D5).
///
/// The decisions arrive as callbacks because `blastit::host`'s `Provenance` is
/// the composition root's type and must not cross into a view crate. **Two**
/// callbacks, deliberately: `is_protected_object` is the public whole object
/// decision (ownership, file capabilities **and** the zero-writable
/// `DT_RPATH`/`DT_RUNPATH` scan) and `is_protected_tree` is the ownership-only
/// tree claim. One callback would silently drop the search-path refusal, which
/// is the half a route uid can exploit by pointing the loader at its own
/// directory.
///
/// The object callback is handed the claim's **noun** (`the NTS libphp`, `the
/// embedded shim`) as well as its path, because only the callback can build the
/// whole sentence's subject and path together. Formatting `{noun}: {detail}`
/// here duplicated the noun (`the NTS libphp: the file (…) could be replaced`),
/// and the noun now reaches `Provenance` as the `Claim`'s name, with
/// [`deployment_refusal`] adding only the route prefix.
#[derive(Clone)]
pub struct Deployment<'a> {
    /// The uid init runs as: root, or init's own in `rootless` mode.
    pub init_uid: u32,
    /// The directory the `Blastfile` came from — every PHP worker's `cwd` and
    /// `include_path` (`ADR-0010` §2).
    pub manifest_dir: PathBuf,
    /// Authorises one object a worker loads: ownership, no file capabilities, no
    /// writable `DT_RPATH`/`DT_RUNPATH` entry. Takes the claim's noun and path.
    pub is_protected_object: &'a dyn Fn(&str, &Path) -> Result<(), String>,
    /// Authorises one tree a worker reads: ownership and permissions only.
    pub is_protected_tree: &'a dyn Fn(&Path) -> Result<(), String>,
}

/// The same gate for a caller with the search and — for a deployment — the
/// provenance to authorise spelled out.
///
/// There is no per-view budget here: `ADR-0012` §12.3 removed `workers`, so the
/// only cap is the deployment's, and it reaches the scheduler, not this gate.
pub fn php_boot_in(
    manifest: &Manifest,
    search: &PhpSearch,
    deployment: Option<&Deployment<'_>>,
) -> PhpBoot {
    let Some((route, entry, _workers)) = first_php_route(manifest) else {
        return PhpBoot::Absent;
    };
    match discover_php(search) {
        Ok(runtime) => {
            // The authorisation comes after discovery — it needs the *resolved*
            // paths — and before the record is handed to stage 1, so a
            // deployment whose pair or tree a route uid could replace never
            // reaches `bind_view_sockets` (`R7`, `B2-R5`).
            if let Some(deployment) = deployment
                && let Some(message) =
                    deployment_refusal(manifest, deployment, &runtime, route, entry)
            {
                return PhpBoot::Refused(message);
            }
            PhpBoot::Proceed(runtime)
        }
        Err(refusal) => PhpBoot::Refused(php_refusal_message(route, entry, &refusal)),
    }
}

/// `R7`/`B2-R5`: the sentence a deployment boot refuses this pair and tree with.
///
/// The **pair** is checked first and keeps `ADR-0010` §4.1's shape — the route,
/// its `entry` (**what the object is**), the offending path, the fix, the
/// `(PHP X.Y, <arch>-<libc>)` tuple, the distro package and `BLASTIT_LIBPHP` —
/// because every way an operator can fix a library is one of those names. The
/// **tree** is a different sentence: nothing about it is fixed by installing a
/// package, so it names what the path is (the directory holding the
/// `Blastfile`, an `entrypoint php`, a `static` root), the directory itself, and
/// the `chown`/`chmod` that fixes it.
///
/// The two decisions come from the caller ([`Deployment`]); this function only
/// formats, so the sentence stays in one place.
pub fn deployment_refusal(
    manifest: &Manifest,
    deployment: &Deployment<'_>,
    runtime: &PhpRuntime,
    route: &str,
    entry: &str,
) -> Option<String> {
    let prefix = format!("route {route:?}: entrypoint php {entry:?}: ");
    for (what, path) in [
        ("the NTS libphp", runtime.libphp.as_path()),
        ("the embedded shim", runtime.shim.as_path()),
    ] {
        // The callback owns the subject: `Provenance` names the claim it was
        // given (`the NTS libphp (…) could be replaced…`), so the sentence reads
        // once instead of `the NTS libphp: the file (…) could be replaced`.
        if let Err(detail) = (deployment.is_protected_object)(what, path) {
            return Some(present_refusal(&prefix, &detail, Some(runtime.version)));
        }
    }
    // One claim at a time, in this order: the first refusal wins, but a claim
    // whose path is not there gets the missing-path sentence (see
    // [`missing_claim`]).
    for (what, path) in php_trees(manifest, deployment) {
        if let Some(message) = missing_claim(&what, &path) {
            return Some(message);
        }
        if let Err(detail) = (deployment.is_protected_tree)(&path) {
            return Some(format!("{what}: {detail}"));
        }
    }
    None
}

/// `R13`: the sentence a manifest-named path that is **not there** refuses with.
///
/// Asked before the deployment's tree decision for the same claim because that
/// check's sentence for a missing path — "it cannot be inspected (No such file
/// or directory)" — reads as a permission problem and sends the operator to
/// `chmod` a file that does not exist. A path the manifest names is *missing* or
/// it is *unprotected*; this is the missing half, and a path that is there but
/// unreadable still goes to the provenance check, which is the one that can say
/// what is wrong with it.
///
/// The test is [`std::fs::metadata`], the same call the composition root's
/// `facts_of` makes, so "missing" here means exactly the `NotFound` that call
/// reports — which **includes a dangling symlink** (`metadata` follows the link,
/// and the target is what the boot would read). That is reported as missing on
/// purpose: it is the sentence an operator can act on, while "cannot be
/// inspected" would name the link rather than the file that is absent. Any other
/// errno — `EACCES`, a symlink loop — is *not* missing and stays with the
/// provenance sentence, which is the one that can say what is wrong with the
/// path.
fn missing_claim(what: &str, path: &Path) -> Option<String> {
    let missing = matches!(
        std::fs::metadata(path),
        Err(ref err) if err.kind() == std::io::ErrorKind::NotFound
    );
    missing.then(|| {
        format!(
            "{what} ({}) is missing (no such file or directory): the manifest names a path this \
             boot cannot read, so a deployment would hand its workers nothing; create it, or \
             correct the path the manifest names",
            path.display()
        )
    })
}

/// The tree claims a deployment boot authorises: the directory the workers'
/// `cwd`/`include_path` is, every `entrypoint php`, and every
/// `[route.static] root` (`ADR-0010` §3, design `B2-R5`).
///
/// A worker can `include` any file those paths reach, so a route uid that can
/// write one of them chooses PHP code the worker will run — which is why the
/// rule is the same one `host::plain_is_protected` applies to the binary a child
/// executes, minus the file-capability half (a tree is read, not loaded).
///
/// `(what, path)`, not the root's `Claim`: a `blastit::host` type may not cross
/// into a view crate (design §4.4 D2), and a refusal only needs the two halves.
fn php_trees(manifest: &Manifest, deployment: &Deployment<'_>) -> Vec<(String, PathBuf)> {
    let mut claims = vec![(
        "the directory holding the Blastfile (the PHP worker's cwd and include_path)".to_string(),
        deployment.manifest_dir.clone(),
    )];
    // The file's one front controller, under the first view's name: every view
    // reaches it (§12.2), so the claim is one file, not one per view.
    if let (Some(php), Some(route)) = (manifest.php(), manifest.routes().first()) {
        claims.push((
            format!("route {:?}: entrypoint php {:?}", route.name(), php.entry),
            deployment.manifest_dir.join(&php.entry),
        ));
    }
    // A mount is the file's, not a route's (§9.1), so the claim names the
    // prefix it answers under.
    for mount in manifest.mounts() {
        claims.push((
            format!("static {:?}: root {:?}", mount.prefix, mount.policy.root),
            deployment.manifest_dir.join(&mount.policy.root),
        ));
    }
    claims
}

/// The file's one front controller: the first view's name, its `entry` and its
/// (always absent) `workers` cap.
///
/// A `Blastfile` declares `entrypoint php` once for the whole file (§12.2), so
/// every view reaches it; the gate names the first view and the entry, which is
/// the shape `ADR-0010` §4.1's sentence has. A file with no view has nothing to
/// route to, so the gate is absent. `workers` is `None` by construction: the
/// language has no `workers` keyword (`ADR-0012` §12.3), so the per-view budget
/// is the deployment's alone and no boot can be refused for one the file names.
fn first_php_route(manifest: &Manifest) -> Option<(&str, &str, Option<u32>)> {
    let php = manifest.php()?;
    let route = manifest.routes().first()?;
    Some((route.name(), php.entry.as_str(), php.workers))
}

/// What stage 0 resolved for `entrypoint php` before a listener was bound
/// (`ADR-0010` §3).
///
/// Both objects — the NTS `libphp` and the shim for its tuple — carry their
/// identity (`dev`, `ino`) beside their path because stage 1 re-opens each
/// `O_RDONLY | O_CLOEXEC | O_NOFOLLOW` and compares the two: a path that
/// changed between the stages is a boot refusal, never a load of whatever is
/// there now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhpRuntime {
    /// The absolute path of the NTS `libphp` stage 0 opened and inspected.
    pub libphp: PathBuf,
    /// `st_dev` of that inode.
    pub dev: u64,
    /// `st_ino` of that inode.
    pub ino: u64,
    /// The version the resolved library is: from its file name, its per-minor
    /// directory, or its own compile-time version string (see [`PhpVersion`]).
    pub version: PhpVersion,
    /// The absolute path of the shim for `(version, target arch, target libc)`.
    pub shim: PathBuf,
    /// `st_dev` of the shim's inode.
    pub shim_dev: u64,
    /// `st_ino` of the shim's inode.
    pub shim_ino: u64,
}
