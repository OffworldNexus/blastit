//! The placement decision: which program plays each role, and the sentence
//! that names what a deployment must change instead (D6/B1, B2).

use std::io;
use std::path::{Path, PathBuf};

use super::EXEC;
use super::install::{FILE_NOUN, Placement};

/// Decides which program plays each role, or names what a deployment must
/// change (D6/B1, B2).
///
/// Pure — `same_file` and `caps_of` are the two things it cannot compute by
/// itself — so every deployment shape, and the sentence it produces, is a unit
/// test:
///
/// * a file that carries the capabilities must be a **dedicated copy**: it may
///   not be the file the children use ([`Placement::init`] against
///   [`Placement::dbproxy`]), compared by device and inode rather than by name,
///   so `blastit` and `blastit-init` are two files even when one is a symlink
///   (B1);
/// * **no** name of the shared binary may carry a file capability: the
///   capability is granted per *file*, and every one of those names is a way to
///   run it;
/// * a child may not `execve` a file with file capabilities **at all** when its
///   bounding set will be emptied, so `--role=dbproxy` may not point at the
///   capable file; the fix is `BLASTIT_EXEC`.
///
/// # Errors
///
/// The sentence an operator reads, naming the file and the `setcap` line.
pub fn placement(
    init: &Path,
    child: &Path,
    plain: &[PathBuf],
    drops_bounding: bool,
    same_file: impl Fn(&Path, &Path) -> bool,
    caps_of: impl Fn(&Path) -> io::Result<bool>,
) -> Result<Placement, String> {
    let caps = |path: &Path| -> Result<bool, String> {
        caps_of(path).map_err(|err| {
            format!(
                "cannot read the file capabilities of {}: {err}: the boot cannot tell whether \
                 the kernel would grant them to a process that runs it",
                path.display()
            )
        })
    };
    // Every name of the shared binary must be capability-free: whichever one a
    // deployment starts, the capability belongs to init's file alone (B1). A
    // name that *is* init's file (the dedicated copy the deployment starts) is
    // not a shared name, and may carry them.
    for name in plain {
        if same_file(name, init) {
            continue;
        }
        if caps(name)? {
            return Err(capable_copy_advice_for(name, init));
        }
    }
    if caps(init)? {
        // The capable file must be init's alone. What it must *not* be is the
        // file the shared binary is: that is the case where the boot cannot name
        // a capability-free file other than init's own image, either because it
        // cannot name one at all or because every name it has *is* that image.
        let shared: Vec<&PathBuf> = plain.iter().filter(|name| !same_file(name, init)).collect();
        if shared.is_empty() {
            return Err(match plain.first() {
                None => format!(
                    "{} carries file capabilities and this installation cannot name the \
                     capability-free {} the children must use instead: {EXEC}",
                    init.display(),
                    FILE_NOUN,
                ),
                Some(named) => capable_copy_advice_for(named, init),
            });
        }
    }
    if drops_bounding && caps(child)? {
        return Err(format!(
            "{} carries file capabilities, and the children of this boot cannot \
             `execve` such a file at all (their bounding set is empty): point {EXEC} at \
             the capability-free copy",
            child.display(),
        ));
    }
    Ok(Placement {
        init: init.to_path_buf(),
        dbproxy: child.to_path_buf(),
    })
}

/// The sentence an operator gets when a file that is *not* init's copy carries
/// the capabilities (D6/B1).
fn capable_copy_advice_for(capable: &Path, init: &Path) -> String {
    format!(
        "{} carries file capabilities, and init runs from {} instead: every process of that \
         uid that can run it becomes init.\n{}",
        capable.display(),
        init.display(),
        capable_copy_advice(capable)
    )
}

/// The recipe that turns the shared file into init's private copy (D6/B1, B2).
///
/// `shared` is the file that has the capabilities and must not: the binary, or
/// any of the names it can be started by — the file itself is what the kernel
/// looks at, so a symlink chain makes them all one mistake.
fn capable_copy_advice(shared: &Path) -> String {
    let resolved = std::fs::read_link(shared).unwrap_or_else(|_| shared.to_path_buf());
    // A symlink target may be relative (`python` → `python3.13`): a recipe that
    // reads `<dir>/python3.13-init` has to be about the *same* directory as the
    // link, not about the current one.
    let resolved = if resolved.is_relative() {
        shared.parent().unwrap_or(Path::new(".")).join(resolved)
    } else {
        resolved
    };
    let copy = resolved.with_file_name(format!(
        "{}-init",
        resolved
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    ));
    let tail = format!(
        "  then start the copy, and set {EXEC}={} so that the database proxy runs the \
         capability-free binary",
        resolved.display()
    );
    format!(
        "{} carries file capabilities: give them to a *dedicated copy* instead, because \
         every process of the uid init runs as could run that file otherwise — and init must \
         be the only one that can.\n  \
         cp {src} {copy}\n  chown <the uid init runs as>:<its gid> {copy}\n  \
         chmod 0500 {copy}\n  setcap '{setcap}+ep' {copy}\n{tail}",
        shared.display(),
        src = resolved.display(),
        copy = copy.display(),
        setcap = blastit_sys::caps::Capability::SETCAP,
        tail = tail,
    )
}
