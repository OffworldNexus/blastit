//! §4: hand `dev`, `check`, `fmt` and `lsp` to the project's own `blastit`.
//!
//! The `blastit` on `PATH` is the machine's install. A project that pinned its
//! own — `uv add --dev blastit` writes `.venv/bin/blastit`, `composer require`
//! writes `vendor/bin/blastit`, `npm` writes `node_modules/.bin/blastit` — means
//! *that* one, so those four commands re-exec it with the same command line and
//! print nothing. `Serve` never does: `--preset`, `--stage=1`, `--role=*`,
//! `--help` and `--version` are answered by the binary that was typed, because
//! a deployment must be the artifact the operator installed (`R6`–`R8`).
//!
//! # Why every decision is made on a descriptor
//!
//! `canonicalize` only *names* the binary. The directory that names it and the
//! binary itself are then opened with `O_NOFOLLOW|O_CLOEXEC`, every check reads
//! `fstat` of those two descriptors, and an ELF image is started as
//! `execveat(fd, "", …, AT_EMPTY_PATH)`: the file that was checked is the file
//! the kernel runs, with no second look at the path in between.
//!
//! A `#!` script has to be `execve`d by path — `binfmt_script` resolves the
//! interpreter itself — so `parent_fd` and `bin_fd` stay open across that call
//! (the inode cannot be recycled while a descriptor names it) and the kernel
//! keeps `$0`/`__file__` pointing at the project's own script.
//!
//! Keeping a descriptor open is **not** what makes that path safe: `execve(path)`
//! resolves the path again. What makes it safe is [`check_tree`], the rule that
//! no directory on the way to the binary can be written by anyone but its owner
//! (or, for `/tmp`, a root-owned sticky directory holding our own child), so no
//! other uid can substitute a file at any component. A future refactor must keep
//! the tree rule, not "keep the fd".
//!
//! # Skipping versus refusing
//!
//! An *auto-discovered* candidate that fails a check is skipped with one
//! `stderr` line and probing continues: a `0775` CI checkout or a
//! third-party-owned `node_modules` must never brick `blastit dev`.
//! `$VIRTUAL_ENV` belongs to that set — an activated venv is *ambient*, a shell
//! that happens to have one did not point at a binary. Only `$BLASTIT_BIN` fails
//! closed (`exit 1`), because that one really does name a path.
//!
//! # The image itself
//!
//! One candidate is answered *before* any of those checks: the one whose
//! `(st_dev, st_ino)` is `/proc/self/exe`'s. It is already running, so there is
//! nothing to hand off to (no refusal, no exec — `attempt` returns `None`), and
//! the checks — ownership, mode, the tree rule — exist to stop *another* binary
//! from being executed. CI names the running image that way on purpose
//! (`docker run -v …/blastit:/usr/local/bin/blastit -e
//! BLASTIT_BIN=/usr/local/bin/blastit`), and a refusal there would refuse the
//! artifact the operator installed.

use std::env;
use std::ffi::OsStr;
use std::fs::{File, Metadata};
use std::os::fd::OwnedFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use blastit_sys::pin::{PinnedKind, owner_clause};
use rustix::fs::{Mode, OFlags};
use rustix::process::geteuid;

use super::Command;
use super::busy::retry_exec;
use super::exec::exec_verified;

/// Non-empty once a handoff has happened, so the project's `blastit` does not
/// hop again (a `vendor/bin/blastit` shim of the same install would loop).
pub(super) const DONE: &str = "BLASTIT_HANDOFF_DONE";

/// The documented escape hatch: any value but `""`/`"0"` turns handoff off.
const NO_HANDOFF: &str = "BLASTIT_NO_LOCAL_HANDOFF";

/// The venv the user activated. Ambient: when it is set there is **no**
/// `./.venv` fallback, so a shell outside the project cannot silently hop — but
/// a failure is a skip, exactly like the auto-discovered locations.
const VIRTUAL_ENV: &str = "VIRTUAL_ENV";

/// The one name that *does* point at a path (`BLASTIT_BIN`, the wheel's own
/// override): a failure is a refusal (`exit 1`), not a skip.
const EXPLICIT: &str = "BLASTIT_BIN";

/// One location that may hold the project's own `blastit`.
struct Candidate {
    path: PathBuf,
    /// `true` only for `$BLASTIT_BIN`, where the user named this exact path: a
    /// failure is then a refusal (`exit 1`), not a skip.
    explicit: bool,
}

/// A candidate that passed every check, kept as the two descriptors the checks
/// ran on so the exec cannot be pointed at anything else.
pub(super) struct Verified {
    /// The canonical parent directory. Never read after verification, and that is
    /// the point: it stays open (this struct is borrowed for the whole of
    /// `exec_verified` in `exec.rs`) across the `execve` of a `#!` script, so the directory
    /// `binfmt_script` resolves through cannot have its inode recycled while the
    /// kernel runs the script.
    _parent: File,
    /// The canonical binary itself, `O_RDONLY|O_CLOEXEC|O_NOFOLLOW`.
    pub(super) bin: File,
    pub(super) path: PathBuf,
    /// Whether the pair [`verify`] compared is `/proc/self/exe`'s — the answer it
    /// already computed. Carried rather than re-derived: a second `stat` of
    /// `/proc/self/exe` in [`attempt`] could fail transiently (`/proc` hidden by a
    /// sandbox) and `execve` the image that is already running for no reason.
    is_self: bool,
}

impl Verified {
    /// Whether [`Self::path`] still names the very file the descriptor was
    /// verified on (same device and inode, not a link). `execve` of a `#!`
    /// script resolves the path again, so this is asked right before each attempt;
    /// the window left is the instant between this `stat` and the `execve`.
    pub(super) fn names_the_verified_file(&self) -> std::io::Result<()> {
        let verified = self.bin.metadata()?;
        let named = std::fs::symlink_metadata(&self.path)?;
        if named.dev() == verified.dev() && named.ino() == verified.ino() {
            return Ok(());
        }
        Err(std::io::Error::other(
            "the path was replaced after it was verified",
        ))
    }
}

/// Hands `command` to the project's `blastit`, or answers why this image keeps
/// running instead.
///
/// Returns `Some(status)` only for a refusal this image must report: a
/// `$BLASTIT_BIN` that failed a check. On a valid handoff the process image is
/// replaced and this never returns.
pub(super) fn attempt(command: Command, argv: &[String]) -> Option<u8> {
    let name = name(command, argv)?;
    if disabled() {
        return None;
    }
    // A working directory that cannot be named has no project in it.
    let cwd = env::current_dir().ok()?;
    for candidate in candidates(&cwd) {
        // Absent is not a failure: the project simply has no `blastit` there.
        if std::fs::symlink_metadata(&candidate.path).is_err() {
            continue;
        }
        let verified = match verify(&candidate.path) {
            Ok(verified) => verified,
            Err(reason) => {
                if candidate.explicit {
                    return Some(refuse(name, &candidate.path, &reason));
                }
                eprintln!(
                    "blastit {name}: skipping local binary {} ({reason}); continuing with the \
                     next candidate or the global binary",
                    candidate.path.display()
                );
                continue;
            }
        };
        if verified.is_self {
            // The project's `blastit` *is* this image (a console script linked
            // to it): handing off would loop, and the global binary is exactly
            // what it would run. The answer is the one `verify` computed from the
            // opened descriptor — `/proc/self/exe` is not stat'ed a second time.
            return None;
        }
        // Never returns on success. A file that cannot be started is the same
        // class of failure as a check that failed, with the same policy.
        crate::coverage::flush();
        let err = retry_exec(|| exec_verified(&verified, argv));
        let reason = err.to_string();
        if candidate.explicit {
            return Some(refuse(name, &verified.path, &reason));
        }
        eprintln!(
            "blastit {name}: cannot run local binary {} (exec failed: {reason}); continuing \
             with the next candidate or the global binary",
            verified.path.display()
        );
    }
    None
}

/// The word the user typed (`dev`, `check`, `test`, `fmt`, `lsp`), or `None` for
/// the one shape that never hands off.
///
/// It comes from `argv`, not from [`Command`]: `blastit test` is `Check`, and a
/// handoff that reported `blastit check:` would name a command nobody typed.
fn name(command: Command, argv: &[String]) -> Option<&str> {
    match command {
        Command::Dev | Command::Check | Command::Fmt | Command::Lsp => {
            argv.first().map(String::as_str)
        }
        Command::Serve => None,
    }
}

/// `§4`'s two switches: a handoff already happened, or the user turned it off.
fn disabled() -> bool {
    if env::var_os(DONE).is_some_and(|value| !value.is_empty()) {
        return true;
    }
    env::var_os(NO_HANDOFF).is_some_and(|value| !value.is_empty() && value != "0")
}

/// Writes the fixed refusal sentence and returns the status for it.
fn refuse(name: &str, path: &Path, reason: &str) -> u8 {
    eprintln!(
        "blastit {name}: refusing local handoff to {}: {reason}; set {NO_HANDOFF}=1 to use \
         the global blastit",
        path.display()
    );
    super::FAILURE
}

/// The candidate locations, in the order §4 pins.
///
/// `$VIRTUAL_ENV` replaces the auto-discovered `.venv` rather than joining it:
/// an activated venv is the environment the user is working in, and silently
/// preferring a `./.venv` next to the working directory would answer a different
/// question. `$BLASTIT_BIN` is appended last and is the only *explicit* one: the
/// user named a path there, so it fails closed instead of being skipped.
fn candidates(cwd: &Path) -> Vec<Candidate> {
    let mut candidates = Vec::with_capacity(4);
    let venv = env::var_os(VIRTUAL_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    candidates.push(Candidate {
        path: match venv {
            Some(venv) => venv.join("bin").join("blastit"),
            None => cwd.join(".venv/bin/blastit"),
        },
        explicit: false,
    });
    candidates.push(Candidate {
        path: cwd.join("vendor/bin/blastit"),
        explicit: false,
    });
    candidates.push(Candidate {
        path: cwd.join("node_modules/.bin/blastit"),
        explicit: false,
    });
    if let Some(named) = env::var_os(EXPLICIT).filter(|value| !value.is_empty()) {
        candidates.push(Candidate {
            path: PathBuf::from(named),
            explicit: true,
        });
    }
    candidates
}

/// §4's checks, all read from the two descriptors.
fn verify(path: &Path) -> Result<Verified, String> {
    let resolved =
        std::fs::canonicalize(path).map_err(|err| format!("the link cannot be resolved: {err}"))?;
    let (Some(parent_dir), Some(file_name)) = (resolved.parent(), resolved.file_name()) else {
        return Err("it has no parent directory".to_string());
    };
    let parent = blastit_sys::open_dir_nofollow(parent_dir)
        .map_err(|err| format!("cannot open {}: {err}", parent_dir.display()))?;
    let parent = File::from(parent);
    let bin =
        open_leaf(&parent, file_name).map_err(|err| format!("cannot open the binary: {err}"))?;
    let bin = File::from(bin);
    let meta = bin
        .metadata()
        .map_err(|err| format!("cannot stat the binary: {err}"))?;
    // §4: the running image is never a handoff target, so it is answered before
    // any of the refusals below. `ci.yml` runs the standalone suite as
    // `docker run -v "$PWD/target/debug/blastit:/usr/local/bin/blastit:ro"
    // -e BLASTIT_BIN=/usr/local/bin/blastit`, where the named candidate **is**
    // `/proc/self/exe` — same `(st_dev, st_ino)` — so the file is already
    // running: there is nothing to hand off to, and refusing it for "owned by uid
    // …" or a writable ancestor would refuse the very image the operator
    // installed. Every *other* binary still meets every check below.
    //
    // The comparison is made once, here, and its answer travels on `Verified`: a
    // second `stat` in `attempt` could fail and `execve` the image that is
    // already running for nothing.
    let is_self = is_running_image(meta.dev(), meta.ino());
    if is_self {
        return Ok(Verified {
            _parent: parent,
            bin,
            path: resolved,
            is_self: true,
        });
    }
    if !meta.is_file() {
        return Err("it is not a regular file".to_string());
    }
    let mode = meta.permissions().mode() & 0o7777;
    if mode & 0o111 == 0 {
        return Err(format!("it is mode {mode:04o}, which is not executable"));
    }
    // The owner rule every pinned path answers to (#383 A): root or this process's uid.
    // `refuse` prints the candidate's path in front, so the shared clause (which names
    // the resolved file once, in its fix) is the sentence, not the whole refusal.
    let euid = geteuid().as_raw();
    if let Some(clause) = owner_clause(&resolved, PinnedKind::File, meta.uid(), euid) {
        return Err(clause);
    }
    if mode & 0o022 != 0 {
        return Err(format!(
            "it is mode {mode:04o}, so another user could have written it"
        ));
    }
    check_tree(&parent, parent_dir, meta.uid())?;
    Ok(Verified {
        _parent: parent,
        bin,
        path: resolved,
        is_self: false,
    })
}

/// No directory on the way to `/` may be writable by anyone but its owner.
///
/// The exception is the one every real Linux has: a root-owned sticky directory
/// (`/tmp`) whose immediate child is owned by this uid or root — nothing another
/// user can remove or replace.
fn check_tree(parent: &File, parent_path: &Path, bin_uid: u32) -> Result<(), String> {
    let mut child_uid = bin_uid;
    let meta = parent
        .metadata()
        .map_err(|err| format!("cannot stat {}: {err}", parent_path.display()))?;
    check_dir(&meta, parent_path, child_uid)?;
    child_uid = meta.uid();
    for dir in parent_path.ancestors().skip(1) {
        let opened = blastit_sys::open_dir_nofollow(dir)
            .map_err(|err| format!("cannot open {}: {err}", dir.display()))?;
        let meta = File::from(opened)
            .metadata()
            .map_err(|err| format!("cannot stat {}: {err}", dir.display()))?;
        check_dir(&meta, dir, child_uid)?;
        child_uid = meta.uid();
    }
    Ok(())
}

/// One directory of [`check_tree`].
fn check_dir(meta: &Metadata, dir: &Path, child_uid: u32) -> Result<(), String> {
    let mode = meta.permissions().mode();
    if mode & 0o022 == 0 {
        return Ok(());
    }
    let sticky_root = meta.uid() == 0
        && mode & 0o1000 != 0
        && (child_uid == geteuid().as_raw() || child_uid == 0);
    if sticky_root {
        return Ok(());
    }
    Err(format!(
        "{} is mode {:04o}, so another user could replace the binary",
        dir.display(),
        mode & 0o7777
    ))
}

/// Is `(dev, ino)` the running image? (`/proc/self/exe`'s own pair.)
///
/// Called once per candidate, in [`verify`]; the answer travels on [`Verified`].
fn is_running_image(dev: u64, ino: u64) -> bool {
    match std::fs::metadata(blastit_sys::exe_path()) {
        Ok(meta) => meta.dev() == dev && meta.ino() == ino,
        Err(_) => false,
    }
}

/// Opens the binary *inside* the verified directory — never by its own path.
fn open_leaf(dir: &File, file_name: &OsStr) -> rustix::io::Result<OwnedFd> {
    rustix::fs::openat(
        dir,
        file_name,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )
}
