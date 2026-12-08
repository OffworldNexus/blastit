//! Units that have one rule each (`cli-ux.md` §5.3): a count with its noun, an elapsed
//! time, and a path as the developer should read it.

use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use crate::text::Text;

/// A number with its noun, in the one plural rule: `1 request`, `2 requests`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Count {
    n: u64,
    singular: &'static str,
    plural: Option<&'static str>,
}

impl Count {
    /// A count of a regular noun, whose plural adds `s`.
    pub const fn noun(n: u64, singular: &'static str) -> Self {
        Self {
            n,
            singular,
            plural: None,
        }
    }

    /// A count of a noun with its own plural, such as `child` and `children`.
    pub const fn irregular(n: u64, singular: &'static str, plural: &'static str) -> Self {
        Self {
            n,
            singular,
            plural: Some(plural),
        }
    }
}

impl fmt::Display for Count {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ", self.n)?;
        if self.n == 1 {
            f.write_str(self.singular)
        } else if let Some(plural) = self.plural {
            f.write_str(plural)
        } else {
            write!(f, "{}s", self.singular)
        }
    }
}

/// An elapsed time: `12.3ms` under a second, `1.2s` under a minute, `3m12s` after.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Elapsed(pub Duration);

impl fmt::Display for Elapsed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let seconds = self.0.as_secs_f64();
        if self.0 < Duration::from_secs(1) {
            write!(f, "{:.1}ms", seconds * 1000.0)
        } else if self.0 < Duration::from_secs(60) {
            write!(f, "{seconds:.1}s")
        } else {
            let whole = self.0.as_secs();
            write!(f, "{}m{:02}s", whole / 60, whole % 60)
        }
    }
}

/// A file path as the developer should read it: `./handler.mjs` inside the working
/// directory, and the path as it is otherwise. The rule is lexical, with no
/// canonicalisation and no `~`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShownPath {
    path: PathBuf,
    cwd: PathBuf,
}

impl ShownPath {
    /// The path `path`, shown from the working directory `cwd`.
    pub fn new(path: impl Into<PathBuf>, cwd: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            cwd: cwd.into(),
        }
    }

    /// The escaped text of the path.
    pub fn shown(&self) -> Text {
        let raw = match self.path.strip_prefix(&self.cwd) {
            Ok(relative) if relative.as_os_str().is_empty() => ".".to_string(),
            Ok(relative) => format!("./{}", relative.display()),
            Err(_) => self.path.display().to_string(),
        };
        Text::new(&raw)
    }
}
