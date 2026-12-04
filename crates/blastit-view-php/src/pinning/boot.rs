//! The boot's pins (`ADR-0010` §3): [`boot_bindings`] re-opens the objects stage 0
//! inspected, records each slot's entry, and renders its INI. [`await_test_swap`]
//! is the debug-only rendezvous the inode-pin legs wait at.

use std::path::Path;
#[cfg(debug_assertions)]
use std::path::PathBuf;
#[cfg(debug_assertions)]
use std::time::{Duration, Instant};

use blastit_manifest::Manifest;
use blastit_php_sapi::{Egress, IniPolicy};
use blastit_sys::pin::SharedObject;

use super::binding::{PhpBinding, PhpBootLimits, PhpSlot};
use super::entry::{boot_entry, pin_entry};
use crate::discovery::PhpRuntime;

/// How long the test-only rendezvous may hold a boot before the wait
/// becomes a refusal rather than a hang.
///
/// Longer than any `cargo test` needs to rename one file (milliseconds), short
/// enough that a stale variable in a developer's shell is a boot failure with a
/// sentence instead of a process nobody can explain.
#[cfg(debug_assertions)]
const TEST_SWAP_TIMEOUT: Duration = Duration::from_secs(30);

/// `<point>.<suffix>`: the two sidecars that make the rendezvous an ordinary
/// pair of files, so both sides talk about the same path without a socket, a
/// pipe, or a second descriptor to pass.
#[cfg(debug_assertions)]
fn swap_sidecar(point: &Path, suffix: &str) -> PathBuf {
    let mut name = point.as_os_str().to_os_string();
    name.push(".");
    name.push(suffix);
    PathBuf::from(name)
}

/// The deterministic window the inode-pin legs in
/// `crates/blastit/tests/e2e_prod_refusals.rs` need between stage 0's record
/// and stage 1's re-open.
///
/// Stage 0 read `BLASTIT_TEST_SWAP_POINT` before the `execve` that strips every
/// `BLASTIT_*` variable and carried the path in the configuration document
/// (`stage0::TEST_SWAP_POINT_MEMBER`); stage 1 reaches this once,
/// immediately before [`boot_bindings`] opens the pair. The boot announces
/// itself by creating `<point>.ready`, then blocks until `<point>.go` exists.
/// The test therefore cannot be early (it waits for `.ready`) and stage 1 cannot
/// be early (it waits for `.go`), so a rename the test makes in between is
/// inside the window because the two sides say so — not because the runner was
/// slow.
///
/// **A test seam with no production arm.** The whole function — and the
/// variable's name in `stage0::TEST_SWAP_POINT_VAR` — exists only under
/// `debug_assertions`, which is what a `cargo test` build is; a release artifact
/// compiles it out and carries no name to act on, which
/// `scripts/build-standalone.sh` measures on the packaged binary instead of
/// trusting the `cfg`. Nothing here is reachable from a route process either:
/// the value lives in the stage-0/stage-1 configuration document, and
/// `blastit-env` strips every `BLASTIT_*` variable from the environment a view
/// or http child is given.
///
/// # Errors
///
/// A sentence naming the point and the fix when `<point>.ready` cannot be
/// written or `<point>.go` does not arrive within `TEST_SWAP_TIMEOUT`. Every
/// call site turns that into this boot's `exit 1` before any listener binds.
#[cfg(debug_assertions)]
pub fn await_test_swap(point: &Path) -> Result<(), String> {
    let ready = swap_sidecar(point, "ready");
    let go = swap_sidecar(point, "go");
    let refuse = |what: &str, path: &Path, err: &str| {
        format!(
            "BLASTIT_TEST_SWAP_POINT={}: {what} {}: {err}; this is a test-only rendezvous and a \
             boot that waits at it never serves — unset it to boot normally",
            point.display(),
            path.display()
        )
    };
    if let Err(err) = std::fs::write(&ready, b"stage 1 is at the swap point\n") {
        return Err(refuse("creating", &ready, &err.to_string()));
    }
    let deadline = Instant::now() + TEST_SWAP_TIMEOUT;
    loop {
        if go.exists() {
            return Ok(());
        }
        if Instant::now() > deadline {
            return Err(refuse(
                "waited",
                &go,
                &format!("for {TEST_SWAP_TIMEOUT:?} without the test releasing the boot"),
            ));
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// `ADR-0010` §3: builds every PHP slot's [`PhpBinding`], or the sentence the
/// boot refuses with.
///
/// Stage 0 recorded `(path, st_dev, st_ino)` for the NTS `libphp` and the shim
/// it inspected in [`PhpRuntime`]; this re-opens both with
/// `O_RDONLY | O_CLOEXEC | O_NOFOLLOW` and refuses a file whose identity moved
/// (a package upgraded between the two stages would otherwise run something
/// nobody inspected). Nothing is loaded here: the descriptors travel into the
/// view child as kept descriptors and the worker `dlopen`s
/// `/proc/self/fd/<n>`.
///
/// `slots` is indexed by **view slot**, with `None` for a slot no manifest route
/// names (a `dev --learn` boot's slot 0 is the unrouted-request fallback), so
/// today's numbering survives the move to values.
///
/// # Errors
///
/// A message naming the route, the file and the fix. Every case is a boot
/// refusal (`exit 1`, no listener bound), never a first-request fault.
pub fn boot_bindings(
    manifest: &Manifest,
    slots: &[Option<PhpSlot>],
    libphp: Option<&PhpRuntime>,
    document_root: &Path,
    limits: PhpBootLimits,
) -> Result<Vec<Option<PhpBinding>>, String> {
    let mut bindings: Vec<Option<PhpBinding>> = slots.iter().map(|_| None).collect();
    // §12.2: one `entrypoint php` for the whole file, so **every** view runs it.
    // A file with no front controller binds nothing.
    let Some(php) = manifest.php() else {
        return Ok(bindings);
    };
    for (slot, values) in slots.iter().enumerate() {
        let Some(values) = values else {
            continue;
        };
        let Some(record) = libphp else {
            return Err(format!(
                "route {:?}: stage 0 recorded no NTS libphp for entrypoint php {:?}, so there \
                 is nothing to load; restart blastit so the discovery gate runs again",
                values.route, php.entry
            ));
        };
        let entry = boot_entry(document_root, &php.entry, &values.route)?;
        let (entry_pin, entry_fd) = pin_entry(&entry, &values.route, &php.entry)?;
        // The same private directory the fork makes the child's `chdir`,
        // `HOME` and `TMPDIR`, so `sys_temp_dir` cannot disagree with them.
        let egress = if values.egress {
            Egress::Allowed
        } else {
            Egress::Denied
        };
        let ini = IniPolicy::new(
            document_root,
            &values.dir,
            limits.request_timeout_s(),
            egress,
        )
        .map_err(|err| {
            format!(
                "route {:?}: the INI lockdown for {} could not be rendered: {err}",
                values.route,
                values.dir.display()
            )
        })?;
        bindings[slot] = Some(PhpBinding {
            libphp: pin_object(
                &record.libphp,
                record.dev,
                record.ino,
                &values.route,
                "libphp",
            )?,
            shim: pin_object(
                &record.shim,
                record.shim_dev,
                record.shim_ino,
                &values.route,
                "shim",
            )?,
            entry,
            declared_entry: php.entry.clone(),
            entry_pin,
            entry_fd,
            document_root: document_root.to_path_buf(),
            ini: ini.as_str().to_owned(),
            view_tmp: values.dir.clone(),
            max_requests: limits.max_requests,
            max_body_bytes: limits.max_body_bytes,
            route: values.route.clone(),
            uid: values.uid,
            script_name: values.script_name.clone(),
            privileges: values.privileges,
            filter: values.filter,
        });
    }
    Ok(bindings)
}

/// Re-opens one inspected object through the shared owner
/// ([`blastit_sys::pin::SharedObject`]) and renders its refusal in this boot's
/// sentence — the route, which object, the file and the fix (`ADR-0010` §3).
///
/// The `(st_dev, st_ino)` record, the `O_RDONLY | O_CLOEXEC | O_NOFOLLOW` open
/// and the `/proc/self/fd/<fd>` spelling live in `blastit-sys` because the
/// Python `libpython` and shim pins are the same primitive (design
/// `universal-distribution.md` §1.1). The entry pin above is deliberately
/// **not** shared: PHP re-resolves `SCRIPT_FILENAME` by path on every request,
/// so it needs `st_size`/`st_ctime` and an `O_PATH` reference, while a
/// `libphp` descriptor is only ever `dlopen`ed.
fn pin_object(
    path: &Path,
    dev: u64,
    ino: u64,
    route: &str,
    what: &str,
) -> Result<SharedObject, String> {
    SharedObject::open(path, Some((dev, ino))).map_err(|err| {
        if matches!(err, blastit_sys::pin::PinError::IdentityChanged { .. }) {
            format!(
                "route {route:?}: {what} {} is not the file stage 0 inspected (st_dev/st_ino \
                 moved), so the worker would load something nobody verified; restore the package \
                 and restart blastit",
                path.display()
            )
        } else {
            format!("route {route:?}: {what}: {err}")
        }
    })
}
