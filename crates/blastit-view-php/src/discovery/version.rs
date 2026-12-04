//! The PHP minor a host library states, and the target tuple its shim is named
//! for (`ADR-0010` §3, §4): [`PhpVersion`], [`target_tuple`] and [`shim_name`].

use super::{php_slug, supported_php_minor};

/// The compile-time target's architecture, as the shim name spells it.
///
/// Deliberately a second spelling of the tuple in `crates/blastit-php-sapi`
/// (`Minor::shim_file()`): that crate is an *optional* dependency of this
/// binary (`php` feature) while this discovery gate compiles on every build, so
/// its tuple cannot be imported here unconditionally (and the no-load guard
/// below bans naming the loader crate at all).
/// `the_shim_name_matches_the_adr_literal` pins this spelling to the ADR-0010
/// §4.1 literals, so the two cannot drift.
const fn target_arch() -> &'static str {
    if cfg!(target_arch = "x86_64") {
        "x86_64"
    } else if cfg!(target_arch = "aarch64") {
        "aarch64"
    } else {
        std::env::consts::ARCH
    }
}

/// The compile-time target's libc, as the shim name spells it (`ADR-0010` §4).
///
/// Pinned by `the_shim_name_matches_the_adr_literal` for the same reason as
/// [`target_arch`].
const fn target_libc() -> &'static str {
    if cfg!(target_env = "musl") {
        "musl"
    } else {
        "gnu"
    }
}

/// `x86_64-gnu`: the half of the ABI tuple that is fixed at compile time.
pub fn target_tuple() -> String {
    format!("{}-{}", target_arch(), target_libc())
}

/// `x86_64-linux-gnu`: the multi-arch directory name a distro installs into.
pub(super) fn multiarch_triplet() -> String {
    format!("{}-linux-{}", target_arch(), target_libc())
}

/// The shim for one host version: `libblastit_php84-x86_64-gnu.so`.
///
/// The `php84` half is the row's `slug` column (`php_slug`), not a re-spelling of
/// the version, so renaming a slug in `packaging/languages.tsv` changes the name
/// stage 0 looks for. An undeclared minor has no slug; discovery refuses it
/// before it can ask for a shim, and the fallback keeps this function total.
pub fn shim_name(version: PhpVersion) -> String {
    let infix = php_slug(version.major(), version.minor())
        .map_or_else(|| format!("php{}", version.number()), str::to_owned);
    format!("libblastit_{infix}-{}.so", target_tuple())
}

/// The PHP version a host `libphp` is, `major.minor` (`ADR-0010` §3).
///
/// Stage 0 derives it statically from the object it opened — its file name, its
/// per-minor directory, or the compile-time version string the object carries —
/// because the alternative (calling `php_version()`) is a `dlopen`, and a
/// `dlopen` in stage 0 is exactly what `ADR-0010` §3 forbids. It is therefore
/// *what the file says it is*, and the `(major, minor)` is checked against the
/// shim's own `blastit_php_minor()` again in stage 1, where a wrong answer
/// becomes a refusal rather than a crash.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PhpVersion {
    major: u8,
    minor: u8,
}

impl PhpVersion {
    /// The version `major.minor`, when both fit a `u8`.
    #[must_use]
    pub const fn new(major: u8, minor: u8) -> Self {
        Self { major, minor }
    }

    /// The version a `libphp` file name states, in every spelling a distro
    /// ships: the dotted `libphp<major.minor>.so`, the hyphenated
    /// `libphp-<major.minor>.so`, a soname such as `libphp<major.minor>.so.0`,
    /// and the **packed** name Alpine's package installs — `libphp<digits>.so`
    /// (Alpine states the minor in its `/usr/lib/php<digits>` directory
    /// instead).
    ///
    /// The packed form needs exactly two digits before the first dot, so
    /// `libphp8.so` (major only) and `libphp841.so` are still `None`. `None`
    /// for a name that carries no version (`libphp.so`): the shim is chosen by
    /// this number, and stating nothing is a refusal rather than a guess.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        let name = name.rsplit('/').next()?;
        let rest = name.strip_prefix("libphp")?;
        let rest = rest.strip_prefix('-').unwrap_or(rest);
        let mut parts = rest.split('.');
        let first = parts.next()?;
        let second = parts.next();
        let major_is_digits = !first.is_empty() && first.bytes().all(|b| b.is_ascii_digit());
        if let (Some(second), true) = (second, major_is_digits)
            && let Some(minor) = digits_prefix(second)
        {
            return Some(Self {
                major: first.parse().ok()?,
                minor,
            });
        }
        Self::packed(first)
    }

    /// The version `php84` (Alpine's per-minor directory) or the digits of a
    /// packed file name state: exactly two ASCII digits, `major` then `minor`.
    ///
    /// `None` for anything else — `php`, `php8`, `php844`, `20240924` — so a
    /// directory that is not per-minor never becomes a version.
    #[must_use]
    pub fn packed(digits: &str) -> Option<Self> {
        let bytes = digits.as_bytes();
        if bytes.len() != 2 || !bytes.iter().all(u8::is_ascii_digit) {
            return None;
        }
        Some(Self {
            major: bytes.first()?.checked_sub(b'0')?,
            minor: bytes.get(1)?.checked_sub(b'0')?,
        })
    }

    /// The version a path component states when it is a per-minor directory:
    /// `php84` (Alpine's `/usr/lib/php84`), `php83`.
    #[must_use]
    pub fn parse_directory(component: &str) -> Option<Self> {
        Self::packed(component.strip_prefix("php")?)
    }

    /// The major version.
    #[must_use]
    pub const fn major(self) -> u8 {
        self.major
    }

    /// The minor version.
    #[must_use]
    pub const fn minor(self) -> u8 {
        self.minor
    }

    /// `"8.4"`, for messages, `(PHP 8.4, …)` tuples and package names.
    #[must_use]
    pub fn dotted(self) -> String {
        format!("{}.{}", self.major, self.minor)
    }

    /// The version `"8.4"` states, the form the stage-1 document carries.
    #[must_use]
    pub fn from_dotted(text: &str) -> Option<Self> {
        let (major, minor) = text.split_once('.')?;
        Some(Self {
            major: major.parse().ok()?,
            minor: minor.parse().ok()?,
        })
    }

    /// Whether this build ships a shim for this minor (`ADR-0010` §4.1).
    ///
    /// The set is the `php` rows of `packaging/languages.tsv`, generated into this
    /// module by `build.rs`. A host on any other minor is refused with one
    /// sentence naming that set, never with the `.dynsym` story of a symbol it
    /// may or may not export.
    #[must_use]
    pub const fn supported(self) -> bool {
        supported_php_minor(self.major, self.minor)
    }

    /// `"84"`, the `libblastit_php84-<arch>-<libc>.so` infix.
    #[must_use]
    pub fn number(self) -> String {
        format!("{}{}", self.major, self.minor)
    }
}

/// The leading decimal run of `text`, as a byte value (`"4.27"` -> `4`).
///
/// One component only: a dotted version's minor is the run before the next
/// dot, and a run that does not fit a `u8` is not a version this build states.
fn digits_prefix(text: &str) -> Option<u8> {
    let run = text.split(|c: char| !c.is_ascii_digit()).next()?;
    if run.is_empty() {
        return None;
    }
    run.parse().ok()
}
