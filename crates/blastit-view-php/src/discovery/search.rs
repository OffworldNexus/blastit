//! Where the `entrypoint php` gate looks (`ADR-0010` §3): the per-minor candidate
//! steps, the library and shim directories, and the [`PhpSearch`] a boot walks.
//! The search names no object; `resolve` opens the one it finds.

use std::ffi::OsStr;
use std::path::PathBuf;

use super::version::{PhpVersion, multiarch_triplet};
use super::{LIBPHP_PROBES, PER_MINOR_DIRS};

/// One step of the discovery order: a file name, and which of
/// [`PhpSearch::lib_dirs`] it is looked for in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LibphpProbe {
    /// The file name, as [`super::LIBPHP_CANDIDATES`] spells it.
    pub(super) name: &'static str,
    /// `None`: every directory, in [`PhpSearch::lib_dirs`] order. `Some("php84")`:
    /// only the per-minor embed directories whose last component is that name, so
    /// a `libphp.so` there is the 8.4 library the *path* names.
    pub(super) per_minor_dir: Option<&'static str>,
}

impl LibphpProbe {
    /// The file name this step looks for.
    #[must_use]
    pub const fn name(self) -> &'static str {
        self.name
    }

    /// The per-minor directory this step is confined to, or `None` for every
    /// directory in [`PhpSearch::lib_dirs`] order.
    #[must_use]
    pub const fn per_minor_dir(self) -> Option<&'static str> {
        self.per_minor_dir
    }
}

/// The multi-arch library directories a distro may put `libphp` in, in order
/// (`ADR-0010` §3).
///
/// The per-minor directories come after the plain `/usr/lib` and before the
/// `/usr/local` half: Alpine installs each embed package as
/// `/usr/lib/php<minor>/libphp.so`, and with `BLASTIT_LIBPHP` unset a fixed name
/// alone cannot reach them — the directory is half of the package's spelling.
/// `/usr/local/lib/php<minor>` is the twin of a copy an operator put there. Both
/// halves walk [`PER_MINOR_DIRS`], the generated table.
///
/// The directory order is *within* one minor: [`LIBPHP_PROBES`] picks the minor
/// first, so a per-minor directory outranks the next minor's plain file name even
/// though it is listed later.
pub fn library_dirs() -> Vec<PathBuf> {
    let triplet = multiarch_triplet();
    let mut dirs = vec![
        format!("/usr/lib/{triplet}"),
        "/usr/lib64".to_string(),
        "/usr/lib".to_string(),
    ];
    dirs.extend(PER_MINOR_DIRS.map(|name| format!("/usr/lib/{name}")));
    dirs.push(format!("/usr/local/lib/{triplet}"));
    dirs.push("/usr/local/lib".to_string());
    dirs.extend(PER_MINOR_DIRS.map(|name| format!("/usr/local/lib/{name}")));
    dirs.into_iter().map(PathBuf::from).collect()
}

/// Whether the discovery may look in the development shim directory.
///
/// `ADR-0010` §4 and `R8`: `BLASTIT_PHP_SHIM_DIR` and `target/php-sapi` are the
/// development and `check` seams. A deployed boot takes the shims the artifact
/// ships — beside the executable — and nothing an environment variable names,
/// because a shim is code that runs inside every PHP worker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhpShimScope {
    /// `blastit`: beside the executable only.
    Deployment,
    /// `blastit dev` and `blastit check`: `BLASTIT_PHP_SHIM_DIR`, then beside
    /// the executable, then the `target/php-sapi` directory `make php-sapi`
    /// writes.
    Development,
}

/// Everything the `entrypoint php` discovery looks at, injectable so a test never
/// depends on the host's `/usr/lib`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PhpSearch {
    /// `BLASTIT_LIBPHP`: when set, the only candidate.
    pub libphp: Option<PathBuf>,
    /// The directories a shim is looked for in, in order.
    pub shim_dirs: Vec<PathBuf>,
    /// The directories the fixed names in [`super::LIBPHP_CANDIDATES`] are looked for
    /// in, in order.
    pub lib_dirs: Vec<PathBuf>,
}

impl PhpSearch {
    /// The real directories for `scope`, with an explicit override.
    pub fn new(libphp: Option<PathBuf>, shim_dir: Option<PathBuf>, scope: PhpShimScope) -> Self {
        let mut shim_dirs = Vec::new();
        if scope == PhpShimScope::Development {
            shim_dirs.extend(shim_dir);
        }
        if let Ok(exe) = std::env::current_exe()
            && let Some(dir) = exe.parent()
        {
            shim_dirs.push(dir.to_path_buf());
        }
        // `make php-sapi` writes `target/php-sapi`; finding it from the running
        // executable is what makes it independent of the working directory a
        // developer started the boot in.
        if scope == PhpShimScope::Development
            && let Ok(exe) = std::env::current_exe()
            && let Some(target) = exe
                .ancestors()
                .find(|dir| dir.file_name() == Some(OsStr::new("target")))
        {
            shim_dirs.push(target.join("php-sapi"));
        }
        Self {
            libphp,
            shim_dirs,
            lib_dirs: library_dirs(),
        }
    }
}

/// The first probe of [`LIBPHP_PROBES`] that exists, in its own order.
///
/// Version-major, then spelling : the *minor* is preferred, and the
/// name only breaks a tie within it, so a host carrying two embed packages
/// serves from the newer one instead of preferring whichever name came first.
pub(super) fn first_existing(search: &PhpSearch) -> Option<PathBuf> {
    LIBPHP_PROBES.iter().find_map(|probe| {
        search
            .lib_dirs
            .iter()
            .filter(|dir| match probe.per_minor_dir {
                None => true,
                Some(minor) => dir.file_name() == Some(OsStr::new(minor)),
            })
            .map(|dir| dir.join(probe.name))
            .find(|path| path.is_file())
    })
}

/// The newest unsupported PHP minor installed in [`PhpSearch::lib_dirs`], when
/// no supported one was found.
///
/// This is a **refusal** scan, not a discovery one: it runs only after
/// [`first_existing`] found nothing, so it cannot change which library a host
/// with a supported package serves. Its one job is to turn "no usable NTS
/// `libphp` was found" into the true sentence for a host whose PHP is simply not
/// a minor this build ships — the version comes from the file name
/// (`libphp8.2.so`, `libphp82.so`) or, for an unversioned `libphp.so`, from the
/// per-minor directory it sits in (`/usr/lib/php82`).
pub(super) fn installed_unsupported(search: &PhpSearch) -> Option<PhpVersion> {
    let mut found: Vec<PhpVersion> = Vec::new();
    for dir in &search.lib_dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        let directory_minor = dir
            .file_name()
            .and_then(OsStr::to_str)
            .and_then(PhpVersion::parse_directory);
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let version = entry
                .file_name()
                .to_str()
                .and_then(PhpVersion::parse)
                .or(directory_minor);
            if let Some(version) = version
                && !version.supported()
            {
                found.push(version);
            }
        }
    }
    found.into_iter().max()
}
