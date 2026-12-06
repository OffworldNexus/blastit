//! The boot's pins (`ADR-0010` §3): [`boot_bindings`] re-opens the objects stage 0
//! inspected, records each slot's entry, and renders its INI.

use std::path::Path;

use blastit_manifest::Manifest;
use blastit_php_sapi::{Egress, IniPolicy};
use blastit_sys::pin::{PinnedKind, SharedObject, owner_clause};

use super::binding::{PhpBinding, PhpBootLimits, PhpSlot};
use super::entry::{boot_entry, pin_entry};
use crate::discovery::PhpRuntime;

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
    init_uid: u32,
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
        let (entry_pin, entry_fd) = pin_entry(&entry, &values.route, &php.entry, init_uid)?;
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
                init_uid,
            )?,
            shim: pin_object(
                &record.shim,
                record.shim_dev,
                record.shim_ino,
                &values.route,
                "shim",
                init_uid,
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
            init_uid,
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
    init_uid: u32,
) -> Result<SharedObject, String> {
    let object = SharedObject::open(path, Some((dev, ino))).map_err(|err| {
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
    })?;
    // The owner rule (R7, #383 A): the object's owner, read from the descriptor just
    // opened, must be root or this boot's uid.
    let owner = object
        .owner()
        .map_err(|err| format!("route {route:?}: {what}: {err}"))?;
    match owner_clause(path, PinnedKind::File, owner, init_uid) {
        Some(clause) => Err(format!(
            "route {route:?}: {what} {}: {clause}",
            path.display()
        )),
        None => Ok(object),
    }
}
