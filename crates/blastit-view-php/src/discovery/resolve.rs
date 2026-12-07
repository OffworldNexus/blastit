//! Resolves the one `libphp` candidate and its shim (`ADR-0010` §3): the file the
//! search found or the boot named, the version it states, and the
//! `(st_dev, st_ino)` record stage 1 re-opens ([`discover_php`]).

use std::ffi::OsStr;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use super::boot::PhpRuntime;
use super::object::{ZendAbi, inspect_object};
use super::refusal::PhpRefusal;
use super::search::{PhpSearch, first_existing, installed_unsupported};
use super::version::{PhpVersion, shim_name};

/// Resolves the NTS `libphp` and its shim, or names why not (`ADR-0010` §3).
///
/// `BLASTIT_LIBPHP` is the only candidate when set — a boot never falls back to
/// a distro copy the operator did not name. Otherwise [`super::LIBPHP_PROBES`] is
/// walked version-major — every spelling of the newest minor, then every
/// spelling of the next one, and so on — each in every directory of
/// [`PhpSearch::lib_dirs`], so the *library's* version wins over both its name
/// and its directory.
///
/// # Both records are the *resolved* path
///
/// Stage 0 may follow symlinks (`/usr/lib/libphp8.so -> libphp8.4.so` is a
/// normal distro layout), but stage 1 re-opens each object
/// `O_NOFOLLOW`-strictly so a link cannot be swapped in between the two
/// stages. Recording the path as given therefore makes a legitimate symlink
/// die in stage 1 with `ELOOP` — after the banner, with no §4.1 sentence. So
/// the record holds `canonicalize`'s answer for both objects: the two stages
/// open the same real file, a link in the distro keeps working, and a link
/// planted after stage 0 is still refused (`ENOENT`/`ELOOP` on the real name
/// is the inode record's job, not the link's).
pub fn discover_php(search: &PhpSearch) -> Result<PhpRuntime, PhpRefusal> {
    let path = match &search.libphp {
        Some(path) => {
            if !path.is_absolute() {
                return Err(PhpRefusal::NotAbsolute { path: path.clone() });
            }
            path.clone()
        }
        None => match first_existing(search) {
            Some(path) => path,
            None => {
                // No supported spelling was found. An installed *unsupported*
                // minor is a different failure from "no libphp at all", and the
                // fix is a different package — so say which one it is rather
                // than sending the operator to look for a library they have.
                if let Some(version) = installed_unsupported(search) {
                    return Err(PhpRefusal::UnsupportedVersion { version });
                }
                return Err(PhpRefusal::Missing {
                    searched: search.lib_dirs.clone(),
                });
            }
        },
    };
    let mut file = std::fs::File::open(&path).map_err(|err| PhpRefusal::NotAFile {
        path: path.clone(),
        detail: err.to_string(),
    })?;
    let metadata = file.metadata().map_err(|err| PhpRefusal::NotAFile {
        path: path.clone(),
        detail: err.to_string(),
    })?;
    if !metadata.is_file() {
        return Err(PhpRefusal::NotAFile {
            path: path.clone(),
            detail: "not a regular file".to_string(),
        });
    }
    // The path stage 1 will re-open. A name that cannot be resolved is a §4.1
    // refusal here, never an `ELOOP` after the banner.
    let path = resolve(&path)?;
    // Three static statements, in the order this file fixes them: the file
    // name (the fast path), the path's per-minor directory, then the object's
    // own bytes. None of them loads anything.
    let named = version_of(&path, &file);
    let stated = path_versions(&path);
    let facts = inspect_object(&mut file).map_err(|detail| PhpRefusal::NotElf {
        path: path.clone(),
        detail,
        version: named.or_else(|| stated.first().map(|stated| stated.version)),
    })?;
    let hinted = named
        .or_else(|| stated.first().map(|stated| stated.version))
        .or(facts.version);
    match facts.abi {
        ZendAbi::Nts => {}
        ZendAbi::Zts => {
            return Err(PhpRefusal::ThreadSafe {
                path: path.clone(),
                version: hinted,
            });
        }
        ZendAbi::NotLibphp => {
            return Err(PhpRefusal::NotLibphp {
                path: path.clone(),
                version: hinted,
            });
        }
        ZendAbi::Unresolved => {
            return Err(PhpRefusal::UnresolvedGlobals {
                path: path.clone(),
                version: hinted,
            });
        }
    }
    // A minor this build has no shim for is refused by name before the
    // `.dynsym` story. The object's own `php_version` body is the most
    // authoritative answer; the path's file name or per-minor directory is the
    // fallback for an object whose body the walk cannot read.
    let stated_version = facts
        .version
        .or(named)
        .or_else(|| stated.first().map(|stated| stated.version));
    if let Some(version) = stated_version
        && !version.supported()
    {
        return Err(PhpRefusal::UnsupportedVersion { version });
    }
    // The worker resolves `php_version` before it can start anything, so an
    // object the loader does not resolve `php_version` to a definition in is
    // refused here — whatever its file name says. An odd object
    // that exports it as `STT_NOTYPE` or with no size is refused later, and for
    // the reason that is actually true.
    if !facts.exports_php_version {
        return Err(PhpRefusal::NoPhpVersion {
            path: path.clone(),
            named,
        });
    }
    let version = choose_version(&path, &stated, facts.version)?;
    // One spelling, the `ADR-0010` §4.1 one: `make php-sapi` writes the same
    // `libblastit_php<minor>-<arch>-<libc>.so` that `Minor::shim_file()` names,
    // so a developer who has just built a shim is found here with no
    // `BLASTIT_PHP_SHIM_DIR`. This lookup never accepts two
    // spellings for the same tuple.
    let shim = shim_name(version);
    let shim_path = search
        .shim_dirs
        .iter()
        .map(|dir| dir.join(&shim))
        .find(|candidate| candidate.is_file())
        .ok_or_else(|| PhpRefusal::NoShim {
            libphp: path.clone(),
            version,
            shim,
            searched: search.shim_dirs.clone(),
        })?;
    let shim_metadata = std::fs::metadata(&shim_path).map_err(|err| PhpRefusal::NotAFile {
        path: shim_path.clone(),
        detail: err.to_string(),
    })?;
    // The shim's own identity, recorded beside the library's: stage 1 re-opens
    // both and compares each against the record (`ADR-0010` §3), because a shim
    // is code that runs inside every PHP worker and a path is not an identity.
    let shim_path = resolve(&shim_path)?;
    Ok(PhpRuntime {
        libphp: path,
        dev: metadata.dev(),
        ino: metadata.ino(),
        version,
        shim: shim_path,
        shim_dev: shim_metadata.dev(),
        shim_ino: shim_metadata.ino(),
    })
}

/// The path a record stores: `canonicalize`'s answer, or a §4.1 refusal.
///
/// [`PhpRefusal::NotAFile`] carries the sentence an operator can act on — the
/// route, its `entry`, the path, the reason, the distro package and
/// `BLASTIT_LIBPHP` — which is the whole point: a link that cannot be resolved
/// must read as "this host cannot embed PHP", not as `errno` in a worker.
fn resolve(path: &Path) -> Result<PathBuf, PhpRefusal> {
    std::fs::canonicalize(path).map_err(|err| PhpRefusal::NotAFile {
        path: path.to_path_buf(),
        detail: format!("its path cannot be resolved ({err})"),
    })
}

/// The version the file's name states, or the name its descriptor resolves to.
///
/// `libphp.so` is usually a symlink to `libphp8.4.so`, and a descriptor's link
/// target says so even when the path does not — a `readlink`, never a load.
/// Both spellings `PhpVersion::parse` knows are accepted, so Alpine's packed
/// `libphp83.so` is a name that states a version.
fn version_of(path: &Path, file: &std::fs::File) -> Option<PhpVersion> {
    let named = path
        .file_name()
        .and_then(OsStr::to_str)
        .and_then(PhpVersion::parse);
    named.or_else(|| {
        let link = std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd())).ok()?;
        link.file_name()
            .and_then(OsStr::to_str)
            .and_then(PhpVersion::parse)
    })
}

/// One minor the **path** states, and the spelling that stated it — for the
/// conflict sentence, so an operator sees which half to rename.
#[derive(Clone, Debug, PartialEq, Eq)]
struct StatedVersion {
    /// The minor.
    version: PhpVersion,
    /// The file name or directory component, as written.
    spelling: String,
}

/// Every PHP minor the path itself states, deduplicated.
///
/// Two spellings are the distro's: the file name (`libphp83.so`,
/// `libphp8.4.so`) and a per-minor parent directory (`/usr/lib/php84`,
/// `/usr/local/lib/php83`). A path with the same minor twice keeps one entry;
/// a path with two different minors still lists both, so [`choose_version`]
/// can refuse rather than pick one.
fn path_versions(path: &Path) -> Vec<StatedVersion> {
    let mut stated: Vec<StatedVersion> = Vec::new();
    let mut push = |version: PhpVersion, spelling: String| {
        if !stated.iter().any(|known| known.version == version) {
            stated.push(StatedVersion { version, spelling });
        }
    };
    if let Some(name) = path.file_name().and_then(OsStr::to_str)
        && let Some(version) = PhpVersion::parse(name)
    {
        push(version, format!("`{name}`"));
    }
    // The immediate parent only: `…/php84/libphp.so` is Alpine's own shape,
    // while a `php84` further up a developer's tree is not a statement about
    // this object.
    if let Some(component) = path
        .parent()
        .and_then(Path::file_name)
        .and_then(OsStr::to_str)
        && let Some(version) = PhpVersion::parse_directory(component)
    {
        push(version, format!("the directory `{component}`"));
    }
    stated
}

/// The one minor the path and the object's own bytes agree on, or the refusal
/// that names every candidate.
///
/// Two different statements are never resolved by a preference: the shim is
/// chosen by this number, and a wrong one is a boot that loads a foreign ABI.
/// So disagreement is a refusal naming each spelling, the `.dynsym` fact and
/// `BLASTIT_LIBPHP`; stating nothing at all is the same sentence with no
/// candidates.
fn choose_version(
    path: &Path,
    stated: &[StatedVersion],
    measured: Option<PhpVersion>,
) -> Result<PhpVersion, PhpRefusal> {
    let mut distinct: Vec<PhpVersion> = stated.iter().map(|stated| stated.version).collect();
    if let Some(measured) = measured
        && !distinct.contains(&measured)
    {
        distinct.push(measured);
    }
    if distinct.len() > 1 {
        return Err(PhpRefusal::VersionConflict {
            path: path.to_path_buf(),
            stated: stated
                .iter()
                .map(|stated| (stated.version, stated.spelling.clone()))
                .collect(),
            measured,
        });
    }
    distinct
        .first()
        .copied()
        .ok_or_else(|| PhpRefusal::NoVersion {
            path: path.to_path_buf(),
        })
}
