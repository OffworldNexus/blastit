//! The checks a deployment boot runs before a uid is let reach a path: the read
//! and traverse question, the execute question and the write question. Each one
//! asks the kernel, and reads the mode bits only when no probe could run.

use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use super::ask::{Probe, Spoken, TimedOut, Verdict, probe};
use super::policy::{sticky_protects_for_all, targets_above, targets_of};
use super::types::{Access, Blocker, DroppedTo, Target, Writable};

/// The first directory of `paths` a view uid could not read or traverse.
///
/// The paths are what a view imports through (see the module documentation), in
/// the order an operator should read them: the interpreter first, because that
/// is where a managed Python under a private home blocks, then the application's
/// own code. `dropped` is the layout: a probe asks as its first view uid, and
/// the mode-bit fallback uses every uid it lists.
///
/// A path that is not there is not this check's business: an import that needs a
/// missing directory fails with its own message, and claiming a permission
/// problem there would send an operator to `chmod` something that does not
/// exist.
///
/// # Errors
///
/// [`TimedOut`], when the probe the check asks the kernel with did not answer.
pub fn unreadable(
    paths: &[PathBuf],
    dropped: &DroppedTo,
    hooks: Option<crate::py::PyForkHooks<'_>>,
) -> Result<Option<Blocker>, TimedOut> {
    by_probe_or_mode(
        &targets_of(paths),
        dropped.probe,
        Probe::Read,
        hooks,
        false,
        dropped,
    )
}

/// The first program of `paths` a child uid could not `execve`.
///
/// dbproxy is `execve`'d as `BLASTIT_UID_BASE + 3`, which is not the owner of
/// anything the deployment installed: the file itself has to be executable by
/// that uid, and every directory on the way to it traversable. Without this the
/// child dies in `execve` with `Permission denied (os error 13)`, which says
/// nothing about which directory a deployment has to open — the same failure
/// mode [`unreadable`] refuses, one stage later.
///
/// # Errors
///
/// [`TimedOut`], when the probe did not answer.
pub fn unexecutable(
    paths: &[PathBuf],
    uid: u32,
    hooks: Option<crate::py::PyForkHooks<'_>>,
    dropped: &DroppedTo,
) -> Result<Option<Blocker>, TimedOut> {
    by_probe_or_mode(
        &targets_of(paths),
        uid,
        Probe::Execute,
        hooks,
        true,
        dropped,
    )
}

/// The first path on `sys.path`, or above one, another uid could write.
///
/// The question is the opposite of [`unreadable`]'s: not "can a view read it"
/// but "can a uid blastit drops to *write* it" — or take it over from above,
/// which for a directory is the same thing. These are the paths the interpreter
/// will import through — its own entries, the working directory blastit was
/// started in, whatever `PYTHONPATH` or a `.pth` file added, and a zip file if
/// one is on the path — because a writable one, or a writable directory above
/// one, is a cross-route code plant whoever put it there.
///
/// The kernel answers, and it is asked **once per uid**, because an ACL can
/// grant exactly one route's uid what it denies every other: the child reports
/// the first path that uid may write, and the refusal names the path and the
/// uid. Every entry is asked about with its parents (see [`targets_above`]);
/// a *sticky* parent — `/tmp` is the one every deployment has — is not a way in
/// when the child below it belongs to nobody blastit drops to, because a uid cannot
/// unlink or rename what it does not own there.
///
/// The mode bits are the fallback for a uid the probe could not drop to, and
/// they are also what *explains* a refusal: other-writable, group-writable when
/// the path's gid is that uid's own (a dropped-to process has no supplementary
/// groups), or sticky — with the same exemption, modelled the same way.
///
/// # Errors
///
/// [`TimedOut`], when a probe did not answer: a `sys.path` that hung is a boot
/// that has to stop, not one that may guess from the mode bits through the same
/// filesystem.
#[cfg_attr(not(feature = "python"), allow(dead_code))]
pub fn writable(
    paths: &[PathBuf],
    dropped: &DroppedTo,
    hooks: Option<crate::py::PyForkHooks<'_>>,
) -> Result<Option<Writable>, TimedOut> {
    let targets = targets_above(paths);
    if targets.is_empty() {
        return Ok(None);
    }
    // One fork per uid: the child reports the first target that uid may write,
    // and "nothing" is an answer too.
    let mut found: Vec<(usize, u32, Verdict)> = Vec::new();
    let mut unasked: Vec<u32> = Vec::new();
    for uid in &dropped.uids {
        match probe(&targets, *uid, Probe::Write, hooks, dropped)? {
            Spoken::Found(verdict) => found.push((verdict.index, *uid, verdict)),
            Spoken::Fine => {}
            Spoken::NoProbe => unasked.push(*uid),
        }
    }
    found.sort_unstable_by_key(|(index, uid, _)| (*index, *uid));
    if let Some((index, uid, verdict)) = found.first() {
        let Some(target) = targets.get(*index) else {
            return Ok(None);
        };
        let why = writable_by_mode(verdict.mode, verdict.gid, *uid)
            .unwrap_or_else(|| "an ACL lets it through".to_string());
        return Ok(Some(Writable {
            path: target.path.clone(),
            entry: target.entry.clone(),
            mode: verdict.mode,
            probed_uid: Some(*uid),
            why,
        }));
    }
    if unasked.is_empty() {
        return Ok(None);
    }

    // The uids the kernel could not be asked for, and what the mode bits say
    // about them: the documented fallback, which cannot see an ACL either way.
    for target in &targets {
        let Ok(metadata) = std::fs::metadata(&target.path) else {
            continue;
        };
        let mode = metadata.permissions().mode();
        if mode & 0o1000 != 0 && sticky_protects_for_all(metadata.uid(), &target.child, dropped) {
            continue;
        }
        for uid in &unasked {
            if let Some(why) = writable_by_mode(mode, metadata.gid(), *uid) {
                return Ok(Some(Writable {
                    path: target.path.clone(),
                    entry: target.entry.clone(),
                    mode: mode & 0o7777,
                    probed_uid: None,
                    why,
                }));
            }
        }
    }
    Ok(None)
}

/// Whether the mode bits alone say `uid` could write a path with this `mode` and
/// `gid`.
///
/// The classes this check names: **other** may write it; the **group** may write
/// it *and* the path's gid is the uid's own (a group class only counts for a uid
/// that is in that group, and a dropped-to process has no supplementary groups,
/// so the gid has to be its own); or it is **sticky** — a `/tmp`-style directory
/// takes a file with a fresh name whatever the sticky bit does about deleting
/// one that is there, which is why [`writable`] exempts a sticky *parent* only
/// when the child below it belongs to nobody blastit drops to.
///
/// The uid is named when the group class is what answered, because the mode bits
/// were the only witness: the message has to say which uid a deployment has to
/// keep out.
#[cfg_attr(not(feature = "python"), allow(dead_code))]
fn writable_by_mode(mode: u32, gid: u32, uid: u32) -> Option<String> {
    if mode & Access::Write.bit() != 0 {
        return Some(
            if mode & 0o1000 != 0 {
                "the sticky bit stops another uid deleting what is there, not writing to it"
            } else {
                "other-writable"
            }
            .to_string(),
        );
    }
    if mode & 0o020 != 0 && gid == uid {
        return Some(format!("group-writable for uid {uid}'s own group"));
    }
    None
}

/// One check: the kernel's answer when it can be asked, the mode bits when it
/// cannot.
///
/// The fallback runs on [`Spoken::NoProbe`] only. A probe that answered "every
/// path is fine" is an answer, and answering it again with the mode bits would
/// refuse exactly the deployments the probe exists for — a directory a view
/// reaches through a group class, or an ACL nobody can read out of the bits.
fn by_probe_or_mode(
    targets: &[Target],
    uid: u32,
    ask: Probe,
    hooks: Option<crate::py::PyForkHooks<'_>>,
    executable: bool,
    dropped: &DroppedTo,
) -> Result<Option<Blocker>, TimedOut> {
    match probe(targets, uid, ask, hooks, dropped)? {
        Spoken::Found(verdict) => {
            let Some(target) = targets.get(verdict.index) else {
                return Ok(None);
            };
            // The path the refusal is about: the target itself, or the directory
            // above it that does not let the uid through.
            let blocked = if verdict.depth == 0 {
                target.path.clone()
            } else {
                target
                    .path
                    .ancestors()
                    .nth(verdict.depth)
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| target.path.clone())
            };
            let access = match (verdict.depth, ask) {
                // A directory on the way is only traversed.
                (depth, _) if depth > 0 => Access::Traverse,
                (_, Probe::Read) => Access::Read,
                (_, Probe::Execute) => Access::Execute,
                (_, Probe::Write) => Access::Write,
            };
            Ok(Some(Blocker {
                path: blocked,
                mode: verdict.mode & 0o777,
                access,
                probed_uid: Some(uid),
            }))
        }
        Spoken::Fine => Ok(None),
        Spoken::NoProbe => Ok(targets
            .iter()
            .find_map(|target| blocks(&target.path, executable).map(unprobed))),
    }
}

/// The same refusal, from the mode bits rather than from the kernel.
fn unprobed(blocker: Blocker) -> Blocker {
    Blocker {
        probed_uid: None,
        ..blocker
    }
}

/// The first path on the way to `path` that a dropped-to uid could not use,
/// read from the mode bits.
///
/// `executable` says what the leaf is for: a program a child `execve`s
/// ([`unexecutable`], `true`) or a directory the interpreter and the application
/// are read through ([`unreadable`], `false`). This is the *fallback*: it cannot
/// see an ACL, and it is only used when a probe could not run at all. Symlinks
/// are followed, because the kernel resolves them.
fn blocks(path: &Path, executable: bool) -> Option<Blocker> {
    for (depth, directory) in path.ancestors().enumerate() {
        if directory.as_os_str().is_empty() {
            continue;
        }
        let Ok(metadata) = std::fs::metadata(directory) else {
            // The path is not there (or not readable to us, which as root or
            // init's uid means it is not there): whatever needed it fails with
            // its own message.
            continue;
        };
        let mode = metadata.permissions().mode() & 0o777;
        if depth == 0 {
            let Some(wanted) = leaf_accesses(metadata.is_dir(), executable) else {
                continue;
            };
            if let Some(access) = wanted.iter().find(|access| mode & access.bit() == 0) {
                return Some(Blocker {
                    path: directory.to_path_buf(),
                    mode,
                    access: *access,
                    probed_uid: None,
                });
            }
            continue;
        }
        if mode & Access::Traverse.bit() == 0 {
            return Some(Blocker {
                path: directory.to_path_buf(),
                mode,
                access: Access::Traverse,
                probed_uid: None,
            });
        }
    }
    None
}

/// What the last path on the way has to allow.
///
/// A directory is both read and descended into — a module inside it is reached
/// by reading the directory and traversing it — and a program only has to be
/// executable. A file that is neither is not this check's business: whether a
/// view could read it is not a permission a deployment has to grant.
fn leaf_accesses(is_dir: bool, executable: bool) -> Option<&'static [Access]> {
    match (executable, is_dir) {
        // A program a child `execve`s: the file itself has to be executable.
        (true, _) => Some(&[Access::Execute]),
        // A directory the interpreter and the application are read through: it
        // is both read and descended into. A file is neither — nothing here runs
        // it, and whether a view could read it is not this check's business.
        (false, true) => Some(&[Access::Read, Access::Traverse]),
        (false, false) => None,
    }
}
