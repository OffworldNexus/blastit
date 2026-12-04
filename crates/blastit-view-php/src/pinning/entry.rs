//! The entry record (`ADR-0010` §3): the boot's and the live reload's resolution
//! of `entrypoint php` to a file, the `O_PATH` pin on it, and [`verify_entry`],
//! the check every request makes before PHP opens the script.

use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};

use rustix::fs::{Mode, OFlags};

use super::binding::EntryPin;

/// The boot's half of the entry resolution: the manifest's `entrypoint php`
/// joined under the manifest directory, refused when that join leaves it
/// **lexically**.
///
/// The boot resolves **nothing**. A deploy reaches its front controller through
/// a symlinked `public/` (or a symlinked `current/`), and `canonicalize` here
/// would make a boot that cannot start the moment a directory is swapped aside.
/// `e2e/rootless/php_entry_swap.py` restarts `blastit dev` while
/// `public -> /tmp/entry-swap-decoy` is a symlink and asserts the boot **starts**
/// and fails closed per request: PHP's `open_basedir` refuses the escaped script
/// with zero decoy opens. The confinement a reload needs lives in
/// [`resolve_entry`], which only a live watcher calls.
///
/// What the boot may not accept is a **declaration** that walks out of the root:
/// an absolute string, or one carrying a `..` component. The manifest parser
/// refuses both, and this is the same rule one layer lower, so a `Manifest`
/// built another way cannot start a pin outside `open_basedir` either.
///
/// # Errors
///
/// A sentence naming the route, the declared entry and the root.
pub(super) fn boot_entry(
    manifest_dir: &Path,
    declared: &str,
    route: &str,
) -> Result<PathBuf, String> {
    let declared_path = Path::new(declared);
    let entry = manifest_dir.join(declared_path);
    let leaves = declared_path.is_absolute()
        || declared_path
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir))
        || !entry.starts_with(manifest_dir);
    if leaves {
        return Err(format!(
            "route {route:?}: entrypoint php {declared:?} leaves the application root {}; a \
             script outside it would also be outside open_basedir",
            manifest_dir.display()
        ));
    }
    Ok(entry)
}

/// The **live reload's** half of the entry resolution: the boot's lexical join
/// ([`boot_entry`]), plus the one confinement only a reload may add.
///
/// A boot resolves nothing; a reload *moves the pin*, so it may not move it onto
/// a file outside the root: the resolved file — symlinks followed, the way
/// `libphp` follows `SCRIPT_FILENAME` — must still be inside the resolved root.
/// A symlink pointing out of the tree is refused, so a save can never widen what
/// the boot confined.
///
/// The returned path is the **declared** join, not the resolved one: it is
/// `SCRIPT_FILENAME`, which the application reads and `open_basedir` is written
/// in terms of. The resolved path is only the confinement check.
///
/// # Errors
///
/// A sentence naming the route, the declared entry and the reason — a path that
/// leaves the root, one that cannot be resolved now (a save caught mid-write,
/// or a file that is gone), or a symlink whose target is outside it.
pub(super) fn resolve_entry(
    manifest_dir: &Path,
    declared: &str,
    route: &str,
) -> Result<PathBuf, String> {
    let entry = boot_entry(manifest_dir, declared, route)?;
    let outside = |resolved: &Path| {
        format!(
            "route {route:?}: entrypoint php {declared:?} resolves to {}, which is outside the \
             application root {}; a script outside it would also be outside open_basedir",
            resolved.display(),
            manifest_dir.display()
        )
    };
    let root = std::fs::canonicalize(manifest_dir).map_err(|err| {
        format!(
            "route {route:?}: entrypoint php {declared:?}: the application root {} cannot be \
             resolved now: {err}",
            manifest_dir.display()
        )
    })?;
    let resolved = std::fs::canonicalize(&entry).map_err(|err| {
        format!(
            "route {route:?}: entrypoint php {declared:?} {} cannot be resolved now: {err}; a save \
             caught mid-write is never pinned, and the file must exist before it can be",
            entry.display()
        )
    })?;
    if !resolved.starts_with(&root) {
        return Err(outside(&resolved));
    }
    Ok(entry)
}

/// `ADR-0010` §3: records the resolved `entrypoint php` — the same record the
/// pair carries, plus `st_size`/`st_ctime` and an `O_PATH` descriptor — or the
/// sentence the boot refuses with.
///
/// The path is followed (`stat(2)`, not `lstat`): `SCRIPT_FILENAME` is a path
/// `libphp` opens, so a deploy that reaches its front controller through a
/// symlinked `current/` has a perfectly ordinary entry. What is recorded is the
/// **inode at the end of that path**, which is what every request re-checks, and
/// what the descriptor keeps allocated.
///
/// The descriptor is `O_PATH`, not the script's own `SCRIPT_FILENAME`:
/// `SCRIPT_FILENAME` must stay the application's own path (a script reads it, and
/// `open_basedir` is written in terms of it), so a descriptor cannot stand in for
/// it the way `/proc/self/fd/<n>` does for `libphp` and the shim. It is held for
/// one reason — an `O_PATH` reference on the inode stops the kernel handing that
/// inode number to a later `create` after an `unlink`, which is the one way a
/// `rm` + recreate could present the recorded `(st_dev, st_ino)` again.
pub(super) fn pin_entry(
    entry: &Path,
    route: &str,
    declared: &str,
) -> Result<(EntryPin, OwnedFd), String> {
    let not_a_file = |detail: String| {
        format!(
            "route {route:?}: entrypoint php {declared:?} is not a file ({}: {detail}); \
             SCRIPT_FILENAME is pinned to it and never taken from the request",
            entry.display()
        )
    };
    let fd = rustix::fs::open(entry, OFlags::PATH | OFlags::CLOEXEC, Mode::empty())
        .map_err(|err| not_a_file(err.to_string()))?;
    // One resolution: the record is `fstat` of the descriptor that is kept, so
    // the numbers and the reference cannot disagree.
    let stat = rustix::fs::fstat(&fd).map_err(|err| not_a_file(err.to_string()))?;
    if !rustix::fs::FileType::from_raw_mode(stat.st_mode).is_file() {
        return Err(not_a_file("it is not a regular file".to_string()));
    }
    let pin = EntryPin {
        dev: stat.st_dev,
        ino: stat.st_ino,
        size: u64::try_from(stat.st_size)
            .map_err(|_| not_a_file("its st_size is negative".to_string()))?,
        ctime_s: stat.st_ctime,
        ctime_ns: i64::try_from(stat.st_ctime_nsec)
            .map_err(|_| not_a_file("its st_ctime is out of range".to_string()))?,
    };
    Ok((pin, fd))
}

/// `ADR-0010` §3, the per-request half: is the file at `entry` still the one the
/// boot recorded?
///
/// Compares the whole record — `(st_dev, st_ino)`, `st_size` and `st_ctime` — of
/// the path as it resolves **now** against what [`crate::pinning::boot_bindings`] recorded, so
/// both shapes of swap are refused instead of executed: a decoy inode *renamed*
/// over the entry (the inside-`manifest_dir` case) and a **rewrite in
/// place**, which keeps the inode and changes only the bytes (what `cp`, `tar -x`
/// and a deploy script do). The comparison follows symlinks because PHP does.
///
/// # Errors
///
/// The refusal sentence: the route, the entry, why it no longer matches, and the
/// fix. It names no secret — every part of it is in the manifest.
pub(crate) fn verify_entry(route: &str, entry: &Path, pin: EntryPin) -> Result<(), String> {
    let changed = |why: String| {
        format!(
            "route {route:?}: entrypoint php {} changed since this boot recorded it ({why}), \
             so this worker will not run it; restart blastit to run the file as it is now, and \
             restore it first if you did not change it",
            entry.display()
        )
    };
    let metadata =
        std::fs::metadata(entry).map_err(|err| changed(format!("cannot be read now: {err}")))?;
    if !metadata.is_file() {
        return Err(changed("it is not a regular file now".to_string()));
    }
    let now = EntryPin::of(&metadata);
    if now != pin {
        let why = if now.dev != pin.dev || now.ino != pin.ino {
            "its st_dev/st_ino moved: it is another file"
        } else {
            "its st_size/st_ctime moved: it was rewritten in place"
        };
        return Err(changed(why.to_string()));
    }
    Ok(())
}
