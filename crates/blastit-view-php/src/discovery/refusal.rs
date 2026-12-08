//! Why the `entrypoint php` gate refused, and the one sentence each refusal reads
//! as (`ADR-0010` §4.1): [`PhpRefusal`], [`php_refusal_message`] and
//! [`php_probe_refusal`].

use std::path::PathBuf;

use super::version::{PhpVersion, shim_name, target_tuple};
use super::{LIBPHP_CANDIDATES, NEWEST_PHP, SUPPORTED_PHP};

/// The distributions' PHP embed packages, named once so every refusal says the
/// same thing (`ADR-0010` §4.1).
///
/// Minor-aware: the version the object or its path states names *its* package,
/// and `None` names [`NEWEST_PHP`]'s. The stock Debian spelling stays beside the
/// per-minor one because Debian 13 and Ubuntu 24.04 install exactly
/// `libphp-embed`.
fn php_packages_hint(version: Option<PhpVersion>) -> String {
    let (dotted, digits) = version.map_or_else(
        || (NEWEST_PHP.dotted(), NEWEST_PHP.number()),
        |version| (version.dotted(), version.number()),
    );
    format!(
        "install the PHP embed package — Debian/Ubuntu: apt install libphp{dotted}-embed \
         (stock Debian: apt install libphp-embed), Alpine: apk add php{digits}-embed, \
         Fedora/RHEL: dnf install php-embedded"
    )
}

/// The minor a refusal names, when it names one — the package the sentence
/// offers is that minor's.
fn refusal_version(refusal: &PhpRefusal) -> Option<PhpVersion> {
    match refusal {
        PhpRefusal::Missing { .. }
        | PhpRefusal::NotAbsolute { .. }
        | PhpRefusal::NotAFile { .. }
        | PhpRefusal::NoVersion { .. } => None,
        PhpRefusal::NotElf { version, .. }
        | PhpRefusal::ThreadSafe { version, .. }
        | PhpRefusal::NotLibphp { version, .. }
        | PhpRefusal::UnresolvedGlobals { version, .. } => *version,
        PhpRefusal::NoPhpVersion { named, .. } => *named,
        PhpRefusal::UnsupportedVersion { version } => Some(*version),
        PhpRefusal::VersionConflict {
            stated, measured, ..
        } => measured.or_else(|| stated.first().map(|stated| stated.0)),
        PhpRefusal::NoShim { version, .. } => Some(*version),
    }
}

/// The one override `ADR-0010` §3 allows.
const PHP_OVERRIDE: &str = "set BLASTIT_LIBPHP=/path/to/libphp.so";

/// `ADR-0010` §4.1's sentence for a **stage-1 probe** refusal.
///
/// The stage-0 gate builds the same shape from the same two halves
/// (`present_refusal`); this is the post-barrier twin, so a shim that will not
/// load, an ABI this build does not speak, a minor that disagrees with the
/// library, or a `worker_init` that hangs reads exactly like a discovery
/// refusal and names the same fix.
pub fn php_probe_refusal(
    route: &str,
    entry: &str,
    problem: &str,
    version: Option<PhpVersion>,
) -> String {
    present_refusal(
        &format!("route {route:?}: entrypoint php {entry:?}: "),
        problem,
        version,
    )
}

/// The sentence an `entrypoint php` boot fails with when the engine will not
/// compile its entry (`ADR-0010` §3).
///
/// The route and the entry as written are the prefix [`php_probe_refusal`] uses,
/// so the two sentences read alike. `engine` is the engine's own message, which
/// names the file and, when the engine gives one, the line; the fix names the
/// line in that case and the file otherwise. No packaging hint: a syntax error is
/// not a missing library.
pub fn php_entry_refusal(route: &str, entry: &str, engine: &str) -> String {
    let fix = if engine.contains(" on line ") {
        "fix the error at that line"
    } else {
        "fix the error in that file"
    };
    format!("route {route:?}: entrypoint php {entry:?}: {engine}; {fix}, then start blastit again")
}

/// Why the `entrypoint php` gate refused, before the sentence names the route.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PhpRefusal {
    /// No `BLASTIT_LIBPHP` and no candidate file: nothing to embed.
    Missing {
        /// The directories that were searched.
        searched: Vec<PathBuf>,
    },
    /// `BLASTIT_LIBPHP` is not an absolute path.
    NotAbsolute {
        /// The value, as given.
        path: PathBuf,
    },
    /// The file could not be opened, or is not a regular file.
    NotAFile {
        /// The candidate.
        path: PathBuf,
        /// The kernel's reason.
        detail: String,
    },
    /// The file is not an ELF shared object this build can inspect.
    NotElf {
        /// The candidate.
        path: PathBuf,
        /// What the walk found instead.
        detail: String,
        /// The version its name states, when it states one.
        version: Option<PhpVersion>,
    },
    /// The object is a ZTS (thread-safe) `libphp`.
    ThreadSafe {
        /// The candidate.
        path: PathBuf,
        /// The version its name states, when it states one.
        version: Option<PhpVersion>,
    },
    /// The object exports neither Zend global, so it is not a `libphp`.
    NotLibphp {
        /// The candidate.
        path: PathBuf,
        /// The version its name states, when it states one.
        version: Option<PhpVersion>,
    },
    /// The object names `executor_globals` but the loader does not resolve it to a
    /// definition here: an import, or a definition at an address the loader does not map.
    /// Such an object is not an NTS `libphp`.
    UnresolvedGlobals {
        /// The candidate.
        path: PathBuf,
        /// The version its name states, when it states one.
        version: Option<PhpVersion>,
    },
    /// The object's `.dynsym` has no `php_version` **name**, so the worker
    /// cannot resolve the symbol it reads its minor from at load time. An
    /// object that exports the name but whose body this walk cannot read is
    /// [`Self::NoVersion`], not this.
    NoPhpVersion {
        /// The candidate.
        path: PathBuf,
        /// The version the path itself states, when it states one — named in
        /// the sentence so an operator sees that the file name does not help.
        named: Option<PhpVersion>,
    },
    /// The host's `libphp` is a PHP minor this build ships no shim for.
    ///
    /// The supported set is stated once, in `SUPPORTED_PHP`, and the refusal
    /// is that sentence: a user does not have to learn `.dynsym` inspection to
    /// hear that their PHP is too old (or too new).
    UnsupportedVersion {
        /// The minor the object or its path states.
        version: PhpVersion,
    },
    /// The path states two different minors, or the path and the object's own
    /// bytes disagree, so no single shim can be chosen.
    VersionConflict {
        /// The candidate.
        path: PathBuf,
        /// Every minor the path states, with the spelling that stated it.
        stated: Vec<(PhpVersion, String)>,
        /// What the object's compile-time version string says, when readable.
        measured: Option<PhpVersion>,
    },
    /// `php_version` is exported in the `.dynsym`, but the version it returns
    /// could not be read from the object — no readable `return PHP_VERSION;`
    /// body, an `STT_NOTYPE` symbol, or `st_size == 0` — and the path states no
    /// minor either.
    NoVersion {
        /// The candidate.
        path: PathBuf,
    },
    /// The host version is known but no shim for its tuple was found.
    NoShim {
        /// The NTS `libphp` that was found.
        libphp: PathBuf,
        /// Its version.
        version: PhpVersion,
        /// The file name that was looked for.
        shim: String,
        /// The directories that were searched.
        searched: Vec<PathBuf>,
    },
}

/// `(PHP 8.4, x86_64-gnu)` and the shim that tuple needs.
///
/// The two halves `ADR-0010` §4.1 requires every version-specific refusal to
/// name, built in one place so they cannot disagree.
fn abi_tuple(version: Option<PhpVersion>) -> Option<(String, String)> {
    let version = version?;
    Some((version.dotted(), shim_name(version)))
}

/// The sentence an `entrypoint php` boot fails with (`ADR-0010` §4.1).
///
/// Both shapes name the route and its `entry`, the distro package that provides
/// the library, and `BLASTIT_LIBPHP`. The version-specific shape also names the
/// `(PHP X.Y, <arch>-<libc>)` tuple and the shim that tuple needs, because
/// "wrong minor" and "no shim" are the two failures an operator can fix by
/// installing a package, and neither is diagnosable without the tuple.
pub fn php_refusal_message(route: &str, entry: &str, refusal: &PhpRefusal) -> String {
    // Every shape names the route **and** its `entry`: a manifest with two PHP
    // routes must let the operator tell which front controller the host cannot
    // serve, and the entry is the only thing that distinguishes them.
    let prefix = format!("route {route:?}: entrypoint php {entry:?}: ");
    let packages = php_packages_hint(refusal_version(refusal));
    match refusal {
        PhpRefusal::Missing { searched } => format!(
            "{prefix}no usable NTS libphp was found (searched BLASTIT_LIBPHP, then {} in {}); \
             {packages}, or {PHP_OVERRIDE}",
            LIBPHP_CANDIDATES.join(", "),
            display_paths(searched),
        ),
        PhpRefusal::NotAbsolute { path } => format!(
            "{prefix}BLASTIT_LIBPHP ({}) is not an absolute path, so the library the \
             boot inspected and the one a worker loads could differ; {packages}, or \
             {PHP_OVERRIDE}",
            path.display()
        ),
        PhpRefusal::NotAFile { path, detail } => format!(
            "{prefix}BLASTIT_LIBPHP ({}) cannot be opened or is not a regular file \
             ({detail}); {packages}, or {PHP_OVERRIDE}",
            path.display()
        ),
        PhpRefusal::NotElf {
            path,
            detail,
            version,
        } => present_refusal(
            &prefix,
            &format!("{} is not an ELF shared object ({detail})", path.display()),
            *version,
        ),
        PhpRefusal::ThreadSafe { path, version } => present_refusal(
            &prefix,
            &format!(
                "{} is a ZTS (thread-safe) libphp, and the embedded worker needs the NTS \
                 build of the same version",
                path.display()
            ),
            *version,
        ),
        PhpRefusal::NotLibphp { path, version } => present_refusal(
            &prefix,
            &format!(
                "{} exports neither executor_globals nor tsrm_startup, so it is not a PHP \
                 embed library",
                path.display()
            ),
            *version,
        ),
        PhpRefusal::UnresolvedGlobals { path, version } => present_refusal(
            &prefix,
            &format!(
                "{} names `executor_globals` but the loader cannot bind it to a definition in \
                 the object (it is only imported, or its definition sits at an address the \
                 process never maps), so it is not an NTS `libphp`",
                path.display()
            ),
            *version,
        ),
        PhpRefusal::NoPhpVersion { path, named } => {
            let name = named.map_or_else(String::new, |version| {
                format!(
                    " (its file name states PHP {}, but a file name cannot replace the symbol)",
                    version.dotted()
                )
            });
            format!(
                "{prefix}{} is an NTS libphp in which the loader cannot bind `php_version` to a \
                 definition (the symbol the embedded worker reads before `php_module_startup` to \
                 learn its minor), so no shim can be chosen for it{name}; {packages}, or \
                 {PHP_OVERRIDE}",
                path.display()
            )
        }
        PhpRefusal::UnsupportedVersion { version } => format!(
            "{prefix}PHP {} is not supported — Blastit supports {SUPPORTED_PHP}",
            version.dotted()
        ),
        PhpRefusal::VersionConflict {
            path,
            stated,
            measured,
        } => {
            let mut candidates: Vec<String> = stated
                .iter()
                .map(|(version, spelling)| format!("{spelling} states PHP {}", version.dotted()))
                .collect();
            if let Some(version) = measured {
                candidates.push(format!(
                    "the `php_version` string the object carries states PHP {}",
                    version.dotted()
                ));
            }
            format!(
                "{prefix}{} states more than one PHP minor — {} — so no single shim can be \
                 chosen for it; give it one versioned name (libphp8.4.so, or the same minor \
                 in another spelling), \
                 keep the distro's directory and file name consistent, or {PHP_OVERRIDE}; \
                 {packages}",
                path.display(),
                candidates.join(", ")
            )
        }
        PhpRefusal::NoVersion { path } => format!(
            "{prefix}{} is an NTS libphp that exports `php_version` in its `.dynsym`, but the \
             version that symbol returns could not be read from its mapped bytes (no readable \
             `return PHP_VERSION;` body — a symbol typed `STT_NOTYPE` or sized `0` is one), and \
             neither its file name nor its directory states a PHP major.minor, so no shim can \
             be chosen for it; give it a versioned name (libphp8.4.so, or the same minor \
             in another spelling), or \
             {PHP_OVERRIDE}; {packages}",
            path.display()
        ),
        PhpRefusal::NoShim {
            libphp,
            version,
            shim,
            searched,
        } => format!(
            "{prefix}no shim {shim} was found for the NTS libphp {} (looked in {}); \
             this host is (PHP {}, {}), and {shim} is what that tuple needs; {packages}, \
             or {PHP_OVERRIDE}",
            libphp.display(),
            display_paths(searched),
            version.dotted(),
            target_tuple(),
        ),
    }
}

/// The version-specific half of [`php_refusal_message`]: the problem, then the
/// tuple, the shim, the package and the override.
pub(super) fn present_refusal(prefix: &str, problem: &str, version: Option<PhpVersion>) -> String {
    let packages = php_packages_hint(version);
    match abi_tuple(version) {
        Some((dotted, shim)) => format!(
            "{prefix}{problem}; this host is (PHP {dotted}, {}), whose embedded shim \
             is {shim}; {packages}, or {PHP_OVERRIDE}",
            target_tuple(),
        ),
        None => format!(
            "{prefix}{problem}; this host is (PHP ?, {}), so no shim can be chosen \
             until the object's version is known; {packages}, or {PHP_OVERRIDE}",
            target_tuple(),
        ),
    }
}

/// The directories as one comma-separated list, for a refusal.
fn display_paths(paths: &[PathBuf]) -> String {
    paths
        .iter()
        .map(|path| path.display().to_string())
        .collect::<Vec<String>>()
        .join(", ")
}
