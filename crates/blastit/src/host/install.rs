//! Installation facts: what blastit was started from, and the program each of
//! its roles is started as (§2.1, §4, D6).
//!
//! Stage 0 names itself again through this type. The file checks it relies on
//! live in `facts`, and the placement decision in `capable`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use blastit_sys::exe_path;

use super::EXEC;
use super::capable::placement;
use super::facts::{has_file_caps, plain_is_protected, same_file};

/// A program that plays one of blastit's roles, and how to ask it for one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reexec {
    /// The path `execve` is given.
    pub program: PathBuf,
    /// The arguments that come before the role's own: `-I -m blastit` under the
    /// wheel, nothing for the standalone binary.
    pub prefix: Vec<OsString>,
}

impl Reexec {
    /// A program asked for a role by its own arguments alone.
    pub fn program(program: &Path) -> Self {
        Self {
            program: program.to_path_buf(),
            prefix: Vec::new(),
        }
    }
}

/// The installation blastit is running from (§2.1, §4).
///
/// Stage 0 is the only stage that uses it: it is what the two `execve`s of §4
/// name, and it carries the interpreter's import path across the barrier into
/// stage 1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host {
    stage1: Reexec,
    dbproxy: Reexec,
    /// The interpreter's `sys.path` as the console script found it, in bytes
    /// (`os.fsencode`): empty for the binary, whose stage 1 `dlopen`s CPython.
    sys_path: Vec<Vec<u8>>,
    /// D6: the capability-free counterpart of the file that may carry the
    /// capabilities — the binary `BLASTIT_EXEC` names — **and every name it can
    /// be started by**.
    ///
    /// A list because a capability is a property of the *file*, not of the name:
    /// `python`, `python3`, `python3.13` and `sys._base_executable` can be one
    /// file, a symlink chain or several, and a deployment that gave any of them
    /// the capabilities gave them to init's uid at large (B1).
    ///
    /// Empty when the installation cannot name such a file, which is only
    /// allowed when nothing carries file capabilities: [`Host::placement`]
    /// refuses a deployment that has to be able to name it and cannot.
    plain: Vec<PathBuf>,
}

/// D6: the noun a capability refusal uses for the file to copy and `setcap`.
///
/// The program is one binary: a wheel starts it through
/// `blastit/_bin/blastit`, so no refusal anywhere names an interpreter.
pub const FILE_NOUN: &str = "binary";

/// What stage 0 execs, once the deployment has been checked (D6/B1, B2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placement {
    /// The program stage 1 is `execve`d as — init's image, which is the file a
    /// deployment may have given the capabilities to.
    pub init: PathBuf,
    /// The program `--role=dbproxy` is `execve`d as: a child's `execve`, which
    /// may never be a file with file capabilities while the child's bounding set
    /// is empty.
    pub dbproxy: PathBuf,
}

impl Host {
    /// The standalone binary: every role is `/proc/self/exe` (§4).
    ///
    /// [`EXEC`] (`BLASTIT_EXEC`) names the capability-free copy of this binary
    /// when the deployment gave the capabilities to a dedicated one (D6/B2); it
    /// is what [`Host::placement`] then hands to `--role=dbproxy`.
    pub fn binary() -> Self {
        let program = Reexec::program(exe_path());
        let plain = std::env::var_os(EXEC)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .into_iter()
            .collect();
        Self {
            stage1: program.clone(),
            dbproxy: program,
            sys_path: Vec::new(),
            plain,
        }
    }

    /// What stage 0 `execve`s to cross the barrier into stage 1 (§4).
    pub fn stage1(&self) -> &Reexec {
        &self.stage1
    }

    /// What stage 0 `execve`s for the credentials-holding role, once the
    /// deployment has been checked (D6).
    ///
    /// [`Host::placement`] is the one to ask: this is the *unchecked* answer,
    /// which is `/proc/self/exe` for a standalone install even when that file
    /// carries the capabilities a child cannot be granted.
    pub fn dbproxy(&self) -> &Reexec {
        &self.dbproxy
    }

    /// The interpreter's import path, for stage 1 to restore (§4).
    pub fn sys_path(&self) -> &[Vec<u8>] {
        &self.sys_path
    }

    /// The capability-free program this installation can name, and every name
    /// it can be started by (D6).
    pub fn plain(&self) -> &[PathBuf] {
        &self.plain
    }

    /// The programs stage 0 must `execve`, or the reason it cannot (D6/B1, B2).
    ///
    /// `drops_bounding` is whether the children's bounding sets will be emptied
    /// ([`blastit_sys::caps::detect`] says): a child cannot `execve` a file with
    /// file capabilities at all, so `--role=dbproxy` must not point at one.
    ///
    /// # Errors
    ///
    /// A sentence naming the file to fix: `BLASTIT_EXEC` for a standalone
    /// install, the interpreter for a wheel. See [`placement`].
    pub fn placement(&self, drops_bounding: bool) -> Result<Placement, String> {
        // `BLASTIT_EXEC` is an operator's variable, so it is the one worth
        // validating by name.
        if let Some(binary) = self.plain.first() {
            if !binary.is_file() {
                return Err(format!(
                    "{EXEC}={} is not a file: a rootless standalone install names the \
                     capability-free copy of the binary there",
                    binary.display()
                ));
            }
            // D6/B2: a child `execve`s this file, and it runs next to the real
            // credentials (§2.2). Root or init's uid owns it, nobody else may
            // write it or the directory it sits in.
            plain_is_protected(binary, rustix::process::geteuid().as_raw())?;
        }
        // A standalone install plays every role itself, and `BLASTIT_EXEC` is
        // the capability-free copy of it (D6/B2).
        let child = self
            .plain
            .first()
            .cloned()
            .unwrap_or_else(|| self.dbproxy.program.clone());
        placement(
            &self.stage1.program,
            &child,
            &self.plain,
            drops_bounding,
            same_file,
            has_file_caps,
        )
    }
}
