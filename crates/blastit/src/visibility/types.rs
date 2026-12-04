//! The vocabulary of the visibility checks: what a uid cannot reach, the uids
//! blastit drops to, the writable paths a deployment must close, and the
//! targets a probe asks about.

use std::collections::BTreeSet;
use std::path::PathBuf;

/// What a uid blastit drops to cannot do with a path — or what another uid can —
/// in the words of the message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// Read it: list it, and read the files in it.
    Read,
    /// Traverse it: reach what is below it.
    Traverse,
    /// Execute it: `execve` a program a child has to run.
    Execute,
    /// Write to it: what no directory on `sys.path` may allow another uid.
    Write,
}

impl Access {
    /// The permission bit a path has to set for this access, which is what the
    /// mode-bit fallback reads.
    pub(super) const fn bit(self) -> u32 {
        match self {
            Self::Read => 0o004,
            Self::Traverse | Self::Execute => 0o001,
            Self::Write => 0o002,
        }
    }

    /// The words the messages use for this access.
    pub const fn phrase(self) -> &'static str {
        match self {
            Self::Read => "not readable and traversable",
            Self::Traverse => "not traversable",
            Self::Execute => "not executable",
            Self::Write => "writable",
        }
    }
}

/// A path a uid blastit drops to cannot reach, and what is wrong with it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Blocker {
    /// The path that blocks, as it was asked for.
    pub path: PathBuf,
    /// Its permission bits, exactly as `chmod` writes them.
    pub mode: u32,
    /// What that uid cannot do with it.
    pub access: Access,
    /// The uid the kernel was asked *as*, when the probe ran; `None` when the
    /// probe could not drop privileges and the mode bits had to answer.
    pub probed_uid: Option<u32>,
}

impl Blocker {
    /// The sentence an operator reads: what is wrong, and what to do about it.
    ///
    /// It names the path, its mode, and both fixes: moving what is unreachable
    /// somewhere every uid can read — for an interpreter, a system-wide Python,
    /// or `UV_PYTHON_INSTALL_DIR` for a uv-managed one — or opening the way to
    /// it, which is the whole path rather than the one directory, so the message
    /// says that too. Both symptoms are named, because the two callers refuse
    /// two different failures: a view losing a lazy import, and a child that
    /// cannot `execve` dbproxy. When the answer came from the kernel it says so,
    /// because a mode that looks wrong and is allowed (an ACL, a group class) is
    /// a different conversation.
    pub fn message(&self) -> String {
        let by = match self.probed_uid {
            Some(uid) => format!(
                "uid {uid} — what the kernel answers with `access(2)` in a process that \
                 dropped to it"
            ),
            None => "a uid blastit drops to — what the mode bits say, because this process \
                     could not drop privileges to ask the kernel"
                .to_string(),
        };
        format!(
            "{} (mode {:04o}) is {} by {}: a view process runs as a uid of its own, and \
             dbproxy as another, so what the owner can do with it says nothing about what \
             they can — and what breaks is a lazy import inside a view \
             (`ModuleNotFoundError: No module named 'stringprep'`, `encodings.idna`, …) or \
             an `execve` (`Permission denied (os error 13)`). Two fixes: move it somewhere \
             every uid blastit drops to can read — for an interpreter, a system-wide \
             Python, or `export UV_PYTHON_INSTALL_DIR=/opt/uv-python` before `uv python \
             install` — or open the way to it: `chmod o+rx {}` here and on every directory \
             above it",
            self.path.display(),
            self.mode,
            self.access.phrase(),
            by,
            self.path.display(),
        )
    }
}

/// A path on `sys.path` that another uid could write to.
///
/// The sandbox is the uid: code that runs in a view runs with that route's
/// grants, so a file planted in a directory on `sys.path` is not a hole in the
/// allowlist — but *which* route imports it is not the planter's choice, and a
/// route that plants a module another route imports is one route writing the
/// code of another. blastit refuses to start rather than serve that.
///
/// `path` is a directory (or a zip file, which is a file on `sys.path`) that has
/// to stop being writable; `entry` is the `sys.path` entry it is about, when
/// that is not `path` itself — an entry *below* a writable directory, one that
/// could be replaced, or created if it is not there yet.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(not(feature = "python"), allow(dead_code))]
pub struct Writable {
    /// What has to stop being writable.
    pub path: PathBuf,
    /// The `sys.path` entry, when it is not `path`: a path that does not exist
    /// yet and could be created in `path`.
    pub entry: Option<PathBuf>,
    /// The permission bits of `path`, exactly as `chmod` writes them.
    pub mode: u32,
    /// The uid the kernel was asked as, when the probe ran.
    pub probed_uid: Option<u32>,
    /// Which class let it through, for the message. It names the uid when the
    /// mode bits were the ones that answered, because that is what an operator has
    /// to look up.
    pub why: String,
}

impl Writable {
    /// The sentence an operator reads for a writable `sys.path` path.
    #[cfg_attr(not(feature = "python"), allow(dead_code))]
    pub fn message(&self) -> String {
        let answer = match self.probed_uid {
            Some(uid) => format!("`access(2)` says uid {uid} may write it ({})", self.why),
            None => format!("the mode bits say so ({})", self.why),
        };
        let what = match &self.entry {
            Some(entry) => format!(
                "{} (mode {:04o}) is writable by another uid, and {} is on `sys.path` below \
                 it: that uid could take the entry over — replace it, or create it if it is \
                 not there yet — and every route would import whatever it left",
                self.path.display(),
                self.mode,
                entry.display(),
            ),
            None => format!(
                "{} (mode {:04o}) is writable by another uid",
                self.path.display(),
                self.mode,
            ),
        };
        let fix = if self.entry.is_some() && self.mode & 0o1000 != 0 {
            format!(
                "Move the project so that the entry is not below a sticky directory a uid \
                 blastit drops to owns — the owner of a sticky directory may rename or \
                 delete anything in it, whatever the entry's own owner is — or `chown` {} \
                 to root",
                self.path.display(),
            )
        } else {
            format!(
                "Start blastit in the code tree, next to the application — a directory only \
                 its owner (and root) can write — or make this one so: `chmod go-w {}`",
                self.path.display(),
            )
        };
        format!(
            "{what}: {answer}. `sys.path` is how a view finds code — the interpreter's own \
             entries, the working directory blastit was started in, and whatever \
             `PYTHONPATH` or a `.pth` file added — and a view process runs as a uid of its \
             own, so a route could plant a module another route imports, and whichever \
             route imports it is not the planter's choice. {fix}",
        )
    }
}

/// The uids blastit drops to, and the one a probe asks the kernel as.
///
/// Every process of the layout that is not init: http, the scheduler, dbproxy
/// and one per route. They are what "another uid" means for a directory on
/// `sys.path` (a group class counts when the directory's gid is one of them),
/// and the first view uid is who a probe speaks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DroppedTo {
    /// Every uid a dropped-to process can run as.
    pub uids: BTreeSet<u32>,
    /// The uid a probe drops to: a view's.
    pub probe: u32,
}

impl DroppedTo {
    /// The layout's uids, with `routes` view uids.
    pub fn of(layout: blastit_manifest::UidLayout, routes: usize) -> Self {
        let mut uids = BTreeSet::new();
        uids.insert(layout.http());
        uids.insert(layout.scheduler());
        uids.insert(layout.dbproxy());
        for index in 0..routes {
            uids.insert(layout.view(index));
        }
        Self {
            uids,
            probe: layout.view(0),
        }
    }
}

/// One thing a probe asks about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    /// The path the child `access(2)`s.
    pub(super) path: PathBuf,
    /// The path *below* this one, whose removal or renaming is the other way a
    /// dropped-to uid could take the entry over. `None` for the entry itself,
    /// where writing it — or creating a file inside it — is the way in.
    pub(super) child: Option<PathBuf>,
    /// The `sys.path` entry this is about, when it is not `path` itself. For the
    /// message: it is the entry a deployment has to protect, and `path` is the
    /// directory that has to stop being writable.
    pub(super) entry: Option<PathBuf>,
}
