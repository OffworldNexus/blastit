//! Critical: a pinned file that is a symbolic link is judged by the link as well
//! as by its target, and a link swapped after boot is a replacement (ADR-0018
//! point 4, R7; #394).
//!
//! Real files and real links in a scratch directory, the real
//! `NodeRuntime::prepare` and `verify_pins`, and a real fork for the case where a
//! view must not start. Nothing here is a mock.
//!
//! `harness = false` for the same reason as `critical_node_spawn`: `fork(2)`
//! refuses a process with more than one thread.

mod common;

use std::fs;
use std::os::unix::fs::{PermissionsExt, lchown, symlink};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use blastit_sys::child::Privileges;
use blastit_view_node::{NodeError, NodeRuntime};
use common::{Case, Host};

const CASES: &[(&str, Case)] = &[
    (
        "a_plain_entry_and_a_link_its_uid_owns_are_admitted",
        a_plain_entry_and_a_link_its_uid_owns_are_admitted,
    ),
    (
        "a_link_retargeted_after_boot_is_a_replacement_and_no_view_forks",
        a_link_retargeted_after_boot_is_a_replacement_and_no_view_forks,
    ),
    (
        "a_link_replaced_by_a_copy_is_a_replacement",
        a_link_replaced_by_a_copy_is_a_replacement,
    ),
    (
        "a_directory_link_retargeted_after_boot_is_a_replacement",
        a_directory_link_retargeted_after_boot_is_a_replacement,
    ),
    (
        "a_dangling_link_is_an_io_error_that_names_the_path",
        a_dangling_link_is_an_io_error_that_names_the_path,
    ),
    (
        "a_group_writable_target_behind_a_link_is_admitted_shared_and_refused_by_drop_to",
        a_group_writable_target_behind_a_link_is_admitted_shared_and_refused_by_drop_to,
    ),
    (
        "a_link_the_view_uid_owns_is_refused_whatever_it_names",
        a_link_the_view_uid_owns_is_refused_whatever_it_names,
    ),
    (
        "a_link_owned_by_another_uid_is_refused_under_shared",
        a_link_owned_by_another_uid_is_refused_under_shared,
    ),
    (
        "a_shim_link_retargeted_after_boot_is_a_replacement",
        a_shim_link_retargeted_after_boot_is_a_replacement,
    ),
    (
        "a_symlinked_node_is_refused_at_open",
        a_symlinked_node_is_refused_at_open,
    ),
];

const OK_ENTRY: &str = "export default { fetch: () => new Response('ok') };\n";

fn main() {
    match common::host() {
        Ok(host) => common::run(CASES, &host),
        Err(reason) => {
            println!("FAIL host: {reason}");
            std::process::exit(1);
        }
    }
}

/// A fresh boot directory under `root`. Each boot writes its own `bootstrap`.
fn boot(root: &Path, name: &str) -> Result<PathBuf, String> {
    let dir = root.join(name);
    blastit_testkit::fs::create_dirs(&dir).map_err(|err| err.to_string())?;
    Ok(dir)
}

/// Long enough for a new link's `st_ctime` to differ from the one it replaces. The
/// kernel stamps ctime from a coarse clock, so a swap inside one tick looks the same.
fn past_a_clock_tick() {
    thread::sleep(Duration::from_millis(20));
}

/// `result` must be a replacement of the `what` object, with `needle` in the reason.
fn expect_replaced(result: Result<(), NodeError>, what: &str, needle: &str) -> Result<(), String> {
    match result {
        Err(NodeError::Replaced {
            what: got, reason, ..
        }) if got == what && reason.contains(needle) => Ok(()),
        Err(other) => Err(format!(
            "expected {what} replaced naming {needle:?}, got: {other}"
        )),
        Ok(()) => Err(format!("{what} was replaced and the pin did not notice")),
    }
}

/// `result` must refuse the `what` object, with `needle` in the reason.
fn expect_refused(
    result: Result<NodeRuntime, NodeError>,
    what: &str,
    needle: &str,
) -> Result<(), String> {
    match result {
        Err(NodeError::Refused {
            what: got, reason, ..
        }) if got == what && reason.contains(needle) => Ok(()),
        Err(other) => Err(format!(
            "expected {what} refused naming {needle:?}, got: {other}"
        )),
        Ok(_) => Err(format!(
            "{what} was admitted; expected a refusal naming {needle:?}"
        )),
    }
}

/// `result` must be an I/O failure on the `what` object at `path`.
fn expect_io(
    result: Result<NodeRuntime, NodeError>,
    what: &str,
    path: &Path,
) -> Result<(), String> {
    match result {
        Err(NodeError::Io {
            what: got,
            path: at,
            ..
        }) if got == what && at == path => Ok(()),
        Err(other) => Err(format!(
            "expected an I/O error on {what} at {}, got: {other}",
            path.display()
        )),
        Ok(_) => Err(format!("{what} at {} was admitted", path.display())),
    }
}

/// A uid that is not this boot's: the owner rule is never what refuses here.
fn other_uid() -> u32 {
    rustix::process::getuid().as_raw().wrapping_add(1)
}

fn a_plain_entry_and_a_link_its_uid_owns_are_admitted(host: &Host) -> Result<(), String> {
    let root = common::scratch("admitted")?;
    let plain = root.join("app/plain.mjs");
    let good = root.join("real/entry.mjs");
    common::write_file(&plain, OK_ENTRY)?;
    common::write_file(&good, OK_ENTRY)?;
    let link = root.join("app/linked.mjs");
    symlink(&good, &link).map_err(|err| err.to_string())?;

    let runtime = common::prepare(host, &boot(&root, "boot-plain")?, &plain)?;
    runtime.verify_pins().map_err(|err| err.to_string())?;
    // The link is this uid's, and what it names is a good file: an ordinary
    // symlinked entry keeps working.
    let runtime = common::prepare(host, &boot(&root, "boot-link")?, &link)?;
    runtime.verify_pins().map_err(|err| err.to_string())
}

fn a_link_retargeted_after_boot_is_a_replacement_and_no_view_forks(
    host: &Host,
) -> Result<(), String> {
    let root = common::scratch("retarget")?;
    let good = root.join("real/good.mjs");
    let evil = root.join("real/evil.mjs");
    common::write_file(&good, OK_ENTRY)?;
    common::write_file(&evil, &OK_ENTRY.replace("ok", "EVIL"))?;
    let link = root.join("app/entry.mjs");
    blastit_testkit::fs::create_dirs(&root.join("app")).map_err(|err| err.to_string())?;
    symlink(&good, &link).map_err(|err| err.to_string())?;
    let runtime = common::prepare(host, &boot(&root, "boot")?, &link)?;
    runtime.verify_pins().map_err(|err| err.to_string())?;

    past_a_clock_tick();
    fs::remove_file(&link).map_err(|err| err.to_string())?;
    symlink(&evil, &link).map_err(|err| err.to_string())?;
    expect_replaced(
        runtime.verify_pins(),
        "entry",
        "the symbolic link itself was replaced or retargeted",
    )?;

    // A fork after the swap is refused before any process exists.
    match common::launch(&runtime, &root.join("work"), common::swapped_env()) {
        Err(reason) if reason.contains("replaced after boot") => Ok(()),
        Err(reason) => Err(format!("the fork refused for the wrong reason: {reason}")),
        Ok(launched) => {
            common::kill_and_reap(launched.pid);
            Err("a view forked from a retargeted link".to_owned())
        }
    }
}

fn a_link_replaced_by_a_copy_is_a_replacement(host: &Host) -> Result<(), String> {
    let root = common::scratch("replaced-by-copy")?;
    let good = root.join("real/entry.mjs");
    common::write_file(&good, OK_ENTRY)?;
    let link = root.join("app/entry.mjs");
    blastit_testkit::fs::create_dirs(&root.join("app")).map_err(|err| err.to_string())?;
    symlink(&good, &link).map_err(|err| err.to_string())?;
    let runtime = common::prepare(host, &boot(&root, "boot")?, &link)?;

    past_a_clock_tick();
    fs::remove_file(&link).map_err(|err| err.to_string())?;
    fs::copy(&good, &link).map_err(|err| err.to_string())?;
    // Not asserted: a link retargeted and then restored to the same target, which
    // leaves the same link identity behind. That is a known gap, bounded by the
    // target's own identity and ctime checks.
    expect_replaced(
        runtime.verify_pins(),
        "entry",
        "it was a symbolic link and is not",
    )
}

fn a_directory_link_retargeted_after_boot_is_a_replacement(host: &Host) -> Result<(), String> {
    let root = common::scratch("dir-link")?;
    common::write_file(&root.join("d1/entry.mjs"), OK_ENTRY)?;
    common::write_file(&root.join("d2/entry.mjs"), OK_ENTRY)?;
    let dir_link = root.join("dl");
    symlink(root.join("d1"), &dir_link).map_err(|err| err.to_string())?;
    let runtime = common::prepare(host, &boot(&root, "boot")?, &dir_link.join("entry.mjs"))?;
    runtime.verify_pins().map_err(|err| err.to_string())?;

    past_a_clock_tick();
    fs::remove_file(&dir_link).map_err(|err| err.to_string())?;
    symlink(root.join("d2"), &dir_link).map_err(|err| err.to_string())?;
    expect_replaced(
        runtime.verify_pins(),
        "entry",
        "the file is a different one",
    )
}

fn a_dangling_link_is_an_io_error_that_names_the_path(host: &Host) -> Result<(), String> {
    let root = common::scratch("dangling")?;
    let link = root.join("app/entry.mjs");
    blastit_testkit::fs::create_dirs(&root.join("app")).map_err(|err| err.to_string())?;
    symlink(root.join("nope.mjs"), &link).map_err(|err| err.to_string())?;
    let result = NodeRuntime::prepare(
        &boot(&root, "boot")?,
        &host.node,
        &host.shim,
        &link,
        Privileges::Shared,
    );
    expect_io(result, "entry", &link)
}

fn a_group_writable_target_behind_a_link_is_admitted_shared_and_refused_by_drop_to(
    host: &Host,
) -> Result<(), String> {
    let root = common::scratch("gw-target")?;
    let gw = root.join("real/gw.mjs");
    common::write_file(&gw, OK_ENTRY)?;
    fs::set_permissions(&gw, fs::Permissions::from_mode(0o666)).map_err(|err| err.to_string())?;
    let link = root.join("app/entry.mjs");
    blastit_testkit::fs::create_dirs(&root.join("app")).map_err(|err| err.to_string())?;
    symlink(&gw, &link).map_err(|err| err.to_string())?;

    let runtime = common::prepare(host, &boot(&root, "boot-shared")?, &link)?;
    runtime.verify_pins().map_err(|err| err.to_string())?;
    expect_refused(
        NodeRuntime::prepare(
            &boot(&root, "boot-drop")?,
            &host.node,
            &host.shim,
            &link,
            Privileges::DropTo(other_uid()),
        ),
        "entry",
        "group- or other-writable",
    )
}

/// The view uid when this process is root: a uid that is neither root nor the owner
/// of any file this suite pins.
const ROOT_VIEW_UID: u32 = 1;

fn is_root() -> bool {
    rustix::process::geteuid().as_raw() == 0
}

/// The view's own uid owns the link, and the file it names belongs to root. The
/// host's `node` and shim are this uid's, and the owner rule would refuse them
/// first, so both are `/proc/version` here: a root-owned, world-readable file that
/// is only ever pinned, never executed, and that the view uid does not own.
///
/// Unprivileged, the view uid is this process's own uid and the link is already its
/// own. As root, the view uid is [`ROOT_VIEW_UID`] and the link is given to it.
fn a_link_the_view_uid_owns_is_refused_whatever_it_names(_host: &Host) -> Result<(), String> {
    let root = common::scratch("owned-link")?;
    let link = root.join("app/entry.mjs");
    blastit_testkit::fs::create_dirs(&root.join("app")).map_err(|err| err.to_string())?;
    symlink("/proc/version", &link).map_err(|err| err.to_string())?;
    let view_uid = if is_root() {
        lchown(&link, Some(ROOT_VIEW_UID), None).map_err(|err| err.to_string())?;
        ROOT_VIEW_UID
    } else {
        rustix::process::getuid().as_raw()
    };
    let proc_version = Path::new("/proc/version");
    expect_refused(
        NodeRuntime::prepare(
            &boot(&root, "boot")?,
            proc_version,
            proc_version,
            &link,
            Privileges::DropTo(view_uid),
        ),
        "entry",
        "is a symbolic link that is owned by the view's uid",
    )
}

/// Under `Shared` the view runs as this boot's uid, so a link another uid owns is
/// refused by the owner rule even when the file it names is good. Giving a link to
/// another uid needs root (`lchown`), so an unprivileged run prints a `skip` line
/// and passes: an unprivileged process cannot create the foreign-owned link at all.
fn a_link_owned_by_another_uid_is_refused_under_shared(host: &Host) -> Result<(), String> {
    if !is_root() {
        println!(
            "skip a_link_owned_by_another_uid_is_refused_under_shared: needs root to give a link to another uid"
        );
        return Ok(());
    }
    let root = common::scratch("foreign-link")?;
    let good = root.join("real/entry.mjs");
    common::write_file(&good, OK_ENTRY)?;
    let link = root.join("app/entry.mjs");
    blastit_testkit::fs::create_dirs(&root.join("app")).map_err(|err| err.to_string())?;
    symlink(&good, &link).map_err(|err| err.to_string())?;
    lchown(&link, Some(ROOT_VIEW_UID), None).map_err(|err| err.to_string())?;
    expect_refused(
        NodeRuntime::prepare(
            &boot(&root, "boot")?,
            &host.node,
            &host.shim,
            &link,
            Privileges::Shared,
        ),
        "entry",
        "is a symbolic link that is owned by uid",
    )
}

fn a_shim_link_retargeted_after_boot_is_a_replacement(host: &Host) -> Result<(), String> {
    let root = common::scratch("shim-link")?;
    let shim_a = root.join("shim-a.node");
    let shim_b = root.join("shim-b.node");
    fs::copy(&host.shim, &shim_a).map_err(|err| err.to_string())?;
    fs::copy(&host.shim, &shim_b).map_err(|err| err.to_string())?;
    let shim = root.join("shim.node");
    symlink(&shim_a, &shim).map_err(|err| err.to_string())?;
    let entry = root.join("app/entry.mjs");
    common::write_file(&entry, OK_ENTRY)?;
    let runtime = NodeRuntime::prepare(
        &boot(&root, "boot")?,
        &host.node,
        &shim,
        &entry,
        Privileges::Shared,
    )
    .map_err(|err| err.to_string())?;
    runtime.verify_pins().map_err(|err| err.to_string())?;

    past_a_clock_tick();
    fs::remove_file(&shim).map_err(|err| err.to_string())?;
    symlink(&shim_b, &shim).map_err(|err| err.to_string())?;
    expect_replaced(
        runtime.verify_pins(),
        "shim",
        "the symbolic link itself was replaced or retargeted",
    )
}

/// A symlinked `node` is refused by the descriptor open that runs it: the owner
/// rule admits the link, and `O_NOFOLLOW` does the rest.
fn a_symlinked_node_is_refused_at_open(host: &Host) -> Result<(), String> {
    let root = common::scratch("node-link")?;
    let node = root.join("node-link");
    symlink(&host.node, &node).map_err(|err| err.to_string())?;
    let entry = root.join("app/entry.mjs");
    common::write_file(&entry, OK_ENTRY)?;
    expect_refused(
        NodeRuntime::prepare(
            &boot(&root, "boot")?,
            &node,
            &host.shim,
            &entry,
            Privileges::Shared,
        ),
        "node",
        "symbolic link",
    )
}
