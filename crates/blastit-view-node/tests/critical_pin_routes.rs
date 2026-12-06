//! Critical: one owner rule for every pinned Node file, for every route uid
//! (ADR-0018 point 4, R7; #383 A, #289).
//!
//! The rule is `blastit_sys::pin::owner_clause`: root or the boot's own uid (`init_uid`)
//! may own a pinned file or a symbolic link, and no other uid may, whichever route it
//! runs under. The suite drives the real `NodeRuntime::prepare` with real files and
//! links. Every case runs unprivileged and skips nothing: the boot's uid is passed in as
//! data, so a refusal is produced by booting with a uid one more than the files' owner.
//! The route uids are computed from the caller's uid (`common::route_uids`), never fixed:
//! a route uid equal to the caller's refuses the caller's own fixtures, so a fixed uid
//! passes on one runner and fails on another. Under root the owner is a route uid instead,
//! since root is always an admitted owner. The `node` binary keeps its mode rule (#476);
//! its owner is judged by the same owner rule.
//!
//! `harness = false`: the cases run in order on the main thread, as in the other Node
//! suites.

mod common;

use std::fs::{self, Permissions};
use std::os::unix::fs::{PermissionsExt, chown, lchown, symlink};
use std::path::{Path, PathBuf};

use blastit_sys::child::Privileges;
use blastit_sys::pin::{PinnedKind, owner_clause, owner_refusal};
use blastit_view_node::{BootIdentity, NodeError, NodeRuntime};
use common::{Case, Host};

/// The route uids the owner rule is checked under: each is a view's own uid, and none is
/// this process's uid, its group or root (`common::route_uids`).
fn route_uids() -> [u32; 4] {
    common::route_uids::<4>(euid())
}

const OK_ENTRY: &str = "export default { fetch: () => new Response('ok') };\n";

const CASES: &[(&str, Case)] = &[
    (
        "a_boot_owned_entry_is_admitted_for_every_route_uid",
        a_boot_owned_entry_is_admitted_for_every_route_uid,
    ),
    (
        "a_group_or_other_writable_entry_is_refused_for_every_route_uid",
        a_group_or_other_writable_entry_is_refused_for_every_route_uid,
    ),
    (
        "a_node_another_uid_owns_is_refused_for_every_route_uid",
        a_node_another_uid_owns_is_refused_for_every_route_uid,
    ),
    (
        "a_symlinked_entry_whose_link_the_boot_owns_is_admitted_for_every_route_uid",
        a_symlinked_entry_whose_link_the_boot_owns_is_admitted_for_every_route_uid,
    ),
    (
        "a_node_link_another_uid_owns_is_refused_for_every_route_uid",
        a_node_link_another_uid_owns_is_refused_for_every_route_uid,
    ),
    (
        "the_refusal_names_the_file_the_owner_and_the_chown_fix",
        the_refusal_names_the_file_the_owner_and_the_chown_fix,
    ),
];

fn main() {
    match common::host() {
        Ok(host) => common::run(CASES, &host),
        Err(reason) => {
            println!("FAIL host: {reason}");
            std::process::exit(1);
        }
    }
}

/// This process's effective uid: the boot's own uid for the admitting cases.
fn euid() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// The owner a refused file or link is given, and the boot uid it is judged against.
/// Neither is root, so the owner rule refuses it. An ordinary run owns its own files
/// and boots one uid away; a root run gives the file to a route uid (root cannot be
/// refused as an owner) and boots as another.
fn foreign_owner() -> (u32, u32) {
    match euid() {
        0 => {
            let [owner, init] = common::route_uids::<2>(0);
            (owner, init)
        }
        me => (me, me.wrapping_add(1)),
    }
}

/// A fresh boot directory under `root`. Each boot writes its own `bootstrap`.
fn boot(root: &Path, name: &str) -> Result<PathBuf, String> {
    let dir = root.join(name);
    blastit_testkit::fs::create_dirs(&dir).map_err(|err| err.to_string())?;
    Ok(dir)
}

fn set_mode(path: &Path, mode: u32) -> Result<(), String> {
    fs::set_permissions(path, Permissions::from_mode(mode))
        .map_err(|err| format!("chmod {}: {err}", path.display()))
}

/// Writes the entry at `path` as `0644`, whatever the umask: the mode is the case's.
fn entry_at(path: &Path) -> Result<(), String> {
    common::write_file(path, OK_ENTRY)?;
    set_mode(path, 0o644)
}

/// A copy of the host's `node` at `dir/name`, `0755` and owned by this process.
fn node_copy(host: &Host, dir: &Path, name: &str) -> Result<PathBuf, String> {
    blastit_testkit::fs::create_dirs(dir).map_err(|err| err.to_string())?;
    let node = dir.join(name);
    fs::copy(&host.node, &node).map_err(|err| format!("copy {}: {err}", host.node.display()))?;
    set_mode(&node, 0o755)?;
    Ok(node)
}

/// A copy of the host's shim, owned by this process and `0644`, that the boot pins.
fn shim_copy(host: &Host, root: &Path) -> Result<PathBuf, String> {
    let shim = root.join("libblastit_node.node");
    fs::copy(&host.shim, &shim).map_err(|err| format!("copy {}: {err}", host.shim.display()))?;
    set_mode(&shim, 0o644)?;
    Ok(shim)
}

/// The runtime for the given objects under `identity`: the real `NodeRuntime::prepare`.
fn prepare_for(
    _host: &Host,
    node: &Path,
    shim: &Path,
    boot_dir: &Path,
    entry: &Path,
    identity: BootIdentity,
) -> Result<NodeRuntime, NodeError> {
    NodeRuntime::prepare(boot_dir, node, shim, entry, identity)
}

/// `result` must admit every pin of the boot.
fn expect_admitted(result: Result<NodeRuntime, NodeError>, uid: u32) -> Result<(), String> {
    let runtime = result.map_err(|err| format!("route uid {uid}: refused: {err}"))?;
    runtime
        .verify_pins()
        .map_err(|err| format!("route uid {uid}: {err}"))
}

/// `result` must refuse the `what` object with `needle` in the reason.
fn expect_refused_naming(
    result: Result<NodeRuntime, NodeError>,
    what: &str,
    uid: u32,
    needle: &str,
) -> Result<(), String> {
    match result {
        Err(NodeError::Refused {
            what: got, reason, ..
        }) if got == what && reason.contains(needle) => Ok(()),
        Err(other) => Err(format!(
            "route uid {uid}: expected {what} refused naming {needle:?}, got: {other}"
        )),
        Ok(_) => Err(format!(
            "route uid {uid}: admitted; expected {what} refused naming {needle:?}"
        )),
    }
}

fn a_boot_owned_entry_is_admitted_for_every_route_uid(host: &Host) -> Result<(), String> {
    // The node, the shim, the bootstrap and the entry are all owned by this boot's
    // uid, so the owner rule admits each route.
    let root = common::scratch("admit")?;
    let node = node_copy(host, &root.join("bin"), "node")?;
    let shim = shim_copy(host, &root)?;
    let entry = root.join("app/index.mjs");
    entry_at(&entry)?;
    for uid in route_uids() {
        let boot_dir = boot(&root, &format!("boot-{uid}"))?;
        let identity = BootIdentity {
            privileges: Privileges::DropTo(uid),
            init_uid: euid(),
        };
        let result = prepare_for(host, &node, &shim, &boot_dir, &entry, identity);
        expect_admitted(result, uid)?;
    }
    Ok(())
}

fn a_group_or_other_writable_entry_is_refused_for_every_route_uid(
    host: &Host,
) -> Result<(), String> {
    let root = common::scratch("writable")?;
    let node = node_copy(host, &root.join("bin"), "node")?;
    let shim = shim_copy(host, &root)?;
    let entry = root.join("app/index.mjs");
    entry_at(&entry)?;
    for mode in [0o664_u32, 0o646] {
        set_mode(&entry, mode)?;
        for uid in route_uids() {
            let boot_dir = boot(&root, &format!("boot-{mode:o}-{uid}"))?;
            let identity = BootIdentity {
                privileges: Privileges::DropTo(uid),
                init_uid: euid(),
            };
            let result = prepare_for(host, &node, &shim, &boot_dir, &entry, identity);
            expect_refused_naming(result, "entry", uid, "is group- or other-writable")?;
        }
    }
    Ok(())
}

fn a_node_another_uid_owns_is_refused_for_every_route_uid(host: &Host) -> Result<(), String> {
    let root = common::scratch("node-owned")?;
    let node = node_copy(host, &root.join("bin"), "node")?;
    let shim = shim_copy(host, &root)?;
    let entry = root.join("app/index.mjs");
    entry_at(&entry)?;
    let (owner, init) = foreign_owner();
    if euid() == 0 {
        chown(&node, Some(owner), None).map_err(|err| err.to_string())?;
    }
    // The pure leg, every run: the shared rule for each route uid as the owner of a
    // pinned file, with a boot uid that is neither root nor any route uid.
    for uid in route_uids() {
        let refusal = owner_refusal(&entry, PinnedKind::File, uid, euid())
            .ok_or_else(|| format!("route uid {uid} was admitted as an owner"))?;
        let fix = format!("Fix: chown root {}.", entry.display());
        if !refusal.contains(&format!("owned by uid {uid}; ")) || !refusal.ends_with(&fix) {
            return Err(format!("route uid {uid}: the refusal is {refusal:?}"));
        }
    }
    // The real pin path: the node file is the one another uid owns, for every route.
    let needle = format!(
        "is a file owned by uid {owner}; only root or init's uid ({init}) may own it. Fix: chown \
         root {}",
        node.display()
    );
    for uid in route_uids() {
        let boot_dir = boot(&root, &format!("boot-owned-{uid}"))?;
        let identity = BootIdentity {
            privileges: Privileges::DropTo(uid),
            init_uid: init,
        };
        let result = prepare_for(host, &node, &shim, &boot_dir, &entry, identity);
        expect_refused_naming(result, "node", uid, &needle)?;
    }
    Ok(())
}

fn a_symlinked_entry_whose_link_the_boot_owns_is_admitted_for_every_route_uid(
    host: &Host,
) -> Result<(), String> {
    let root = common::scratch("link-admit")?;
    let node = node_copy(host, &root.join("bin"), "node")?;
    let shim = shim_copy(host, &root)?;
    let real = root.join("real/index.mjs");
    entry_at(&real)?;
    let link = root.join("app/index.mjs");
    blastit_testkit::fs::create_dirs(&root.join("app")).map_err(|err| err.to_string())?;
    symlink(&real, &link).map_err(|err| err.to_string())?;
    for uid in route_uids() {
        let boot_dir = boot(&root, &format!("boot-link-{uid}"))?;
        let identity = BootIdentity {
            privileges: Privileges::DropTo(uid),
            init_uid: euid(),
        };
        let result = prepare_for(host, &node, &shim, &boot_dir, &link, identity);
        expect_admitted(result, uid)?;
    }
    Ok(())
}

fn a_node_link_another_uid_owns_is_refused_for_every_route_uid(host: &Host) -> Result<(), String> {
    // The node path is a symbolic link to a real copy of the binary: the link is judged
    // by its own owner before the file it names, so the target's owner never decides.
    let root = common::scratch("node-link")?;
    let real = node_copy(host, &root.join("real"), "node")?;
    let shim = shim_copy(host, &root)?;
    let entry = root.join("app/index.mjs");
    entry_at(&entry)?;
    let link = root.join("bin/node-link");
    blastit_testkit::fs::create_dirs(&root.join("bin")).map_err(|err| err.to_string())?;
    symlink(&real, &link).map_err(|err| err.to_string())?;
    let (owner, init) = foreign_owner();
    if euid() == 0 {
        lchown(&link, Some(owner), None).map_err(|err| err.to_string())?;
    }
    let needle = format!(
        "is a symbolic link owned by uid {owner}; only root or init's uid ({init}) may own it. \
         Fix: chown -h root {}",
        link.display()
    );
    for uid in route_uids() {
        let boot_dir = boot(&root, &format!("boot-node-link-{uid}"))?;
        let identity = BootIdentity {
            privileges: Privileges::DropTo(uid),
            init_uid: init,
        };
        let result = prepare_for(host, &link, &shim, &boot_dir, &entry, identity);
        expect_refused_naming(result, "node", uid, &needle)?;
    }
    Ok(())
}

/// The refusal a boot prints is one line that names the file, the owner uid, the
/// boot's uid and the `chown` that fixes it, and nothing else: the sentence is built
/// from the path and the uids only, so no environment value or secret can reach it.
fn the_refusal_names_the_file_the_owner_and_the_chown_fix(_host: &Host) -> Result<(), String> {
    let path = Path::new("/srv/app/index.mjs");
    // A pure judgement of literal uids: no file is created, so no caller uid is involved.
    let clause = owner_clause(path, PinnedKind::File, 1001, 2000)
        .ok_or_else(|| "route uid 1001 was admitted as an owner".to_owned())?;
    let text = NodeError::Refused {
        what: "entry",
        path: path.to_path_buf(),
        reason: clause,
    }
    .to_string();
    let expected = "entry /srv/app/index.mjs: is a file owned by uid 1001; only root or init's \
                    uid (2000) may own it. Fix: chown root /srv/app/index.mjs.";
    if text != expected {
        return Err(format!("the refusal is {text:?}"));
    }
    if text.contains('\n') {
        return Err(format!("the refusal spans more than one line: {text:?}"));
    }
    Ok(())
}
