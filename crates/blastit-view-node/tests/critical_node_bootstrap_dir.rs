//! Critical: the bootstrap directory a Node view loads from is pinned, and a `DropTo`
//! boot refuses a scratch chain its view uid can write (#354, ADR-0018 point 4).
//!
//! Real `node`, real addon, real `view.chan` over `UnixStream::pair()`. The attack is a
//! same-uid `rename(2)` of `scratch/bootstrap` plus a replacement directory whose
//! `view.mjs` writes a marker file when it is imported. A marker on disk after a case
//! means the swapped module ran.
//!
//! The swap is made at three points. Before the fork, after the parent's check: the
//! parent refuses. Between the parent's check and the child's exec, from the forker's
//! hook: the child refuses. After `launch` returns: the child's check and `node`'s
//! reads run in the child, with no point the parent can synchronise on, so that case
//! accepts either ordering and asserts the marker is absent in both.

mod common;

use std::cell::RefCell;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use blastit_sys::child::Privileges;
use blastit_view_node::{BOOTSTRAP_SOURCE, BootIdentity, NodeError, NodeRuntime};
use common::{Case, Host};

const CASES: &[(&str, Case)] = &[
    (
        "an_untouched_bootstrap_directory_starts_and_serves",
        an_untouched_bootstrap_directory_starts_and_serves,
    ),
    (
        "a_swap_before_the_fork_is_refused_and_never_loaded",
        a_swap_before_the_fork_is_refused_and_never_loaded,
    ),
    (
        "a_swap_between_the_verify_and_the_exec_is_refused_by_the_child",
        a_swap_between_the_verify_and_the_exec_is_refused_by_the_child,
    ),
    (
        "a_swap_after_the_fork_never_loads_the_swapped_module",
        a_swap_after_the_fork_never_loads_the_swapped_module,
    ),
    (
        "a_directory_change_alone_is_refused_and_named",
        a_directory_change_alone_is_refused_and_named,
    ),
    (
        "drop_to_refuses_a_scratch_the_view_uid_can_write",
        drop_to_refuses_a_scratch_the_view_uid_can_write,
    ),
    (
        "drop_to_refuses_an_ancestor_the_view_uid_can_write",
        drop_to_refuses_an_ancestor_the_view_uid_can_write,
    ),
    (
        "drop_to_refuses_a_scratch_the_view_uid_owns",
        drop_to_refuses_a_scratch_the_view_uid_owns,
    ),
    (
        "drop_to_names_a_sticky_folder_as_unfixable_by_chmod",
        drop_to_names_a_sticky_folder_as_unfixable_by_chmod,
    ),
    (
        "drop_to_admits_a_scratch_chain_the_view_uid_cannot_write",
        drop_to_admits_a_scratch_chain_the_view_uid_cannot_write,
    ),
];

const OK_ENTRY: &str = "export default { fetch: () => new Response('ok') };\n";

/// The refusal a sticky folder gets, word for word (`admit_scratch_chain`).
const STICKY_FIX: &str = "such as /var/lib/blastit.";

fn main() {
    match common::host() {
        Ok(host) => common::run(CASES, &host),
        Err(reason) => {
            println!("FAIL host: {reason}");
            std::process::exit(1);
        }
    }
}

/// A uid that is not this boot's: the `DropTo` view uid in the cases below.
fn other_uid() -> u32 {
    rustix::process::getuid().as_raw().wrapping_add(1)
}

/// A fresh scratch root with the entry written under `app/`.
fn fixture(name: &str) -> Result<(PathBuf, PathBuf), String> {
    let root = common::scratch(name)?;
    let entry = root.join("app/entry.mjs");
    common::write_file(&entry, OK_ENTRY)?;
    Ok((root, entry))
}

/// The directory `runtime` loads its bootstrap from.
fn bootstrap_dir(runtime: &NodeRuntime) -> Result<PathBuf, String> {
    runtime
        .bootstrap_path()
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| "the bootstrap has no directory".to_owned())
}

/// The replacement `view.mjs`: a marker write, then the real bootstrap. Importing it
/// creates `marker`.
fn marked_source(marker: &Path) -> String {
    format!(
        "import {{ writeFileSync }} from 'node:fs';\nwriteFileSync('{}', 'ran');\n{BOOTSTRAP_SOURCE}",
        marker.display()
    )
}

/// The same-uid swap: `dir` is renamed to `bootstrap.old`, and a new directory takes its
/// name, holding `view_source` as `view.mjs` and copies of the two sibling modules.
fn swap_directory(dir: &Path, view_source: &str) -> Result<(), String> {
    let old = dir.with_file_name("bootstrap.old");
    fs::rename(dir, &old).map_err(|err| format!("rename {}: {err}", dir.display()))?;
    blastit_testkit::fs::create_dirs(dir)
        .map_err(|err| format!("create {}: {err}", dir.display()))?;
    common::write_file(&dir.join("view.mjs"), view_source)?;
    for sibling in ["upgrade.mjs", "accounting.mjs"] {
        fs::copy(old.join(sibling), dir.join(sibling))
            .map_err(|err| format!("copy {sibling}: {err}"))?;
    }
    Ok(())
}

fn set_mode(path: &Path, mode: u32) -> Result<(), String> {
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
        .map_err(|err| format!("chmod {mode:o} {}: {err}", path.display()))
}

/// The marker must not exist: the swapped module never ran.
fn reject_marker(marker: &Path) -> Result<(), String> {
    if marker.exists() {
        Err(format!(
            "the swapped bootstrap ran: {} exists",
            marker.display()
        ))
    } else {
        Ok(())
    }
}

/// The verdict must be a replacement of the bootstrap directory or of a file in it, and
/// nothing else.
fn expect_bootstrap_replaced(result: Result<(), NodeError>) -> Result<(), String> {
    match result {
        Err(NodeError::Replaced { what, .. })
            if what == "bootstrap" || what == "bootstrap directory" =>
        {
            Ok(())
        }
        Err(other) => Err(format!(
            "expected the bootstrap to be replaced, got: {other}"
        )),
        Ok(()) => Err("a swapped bootstrap directory passed verification".to_owned()),
    }
}

/// The refusal must name `dir`, the scratch refusal, the `fix` and the sentence `names`.
fn expect_refused_scratch(
    result: Result<NodeRuntime, NodeError>,
    dir: &Path,
    fix: &str,
    names: &str,
) -> Result<(), String> {
    match result {
        Err(NodeError::Refused {
            what: "scratch",
            path,
            reason,
        }) if path.as_path() == dir && reason.contains(fix) && reason.contains(names) => Ok(()),
        Err(other) => Err(format!(
            "expected {} to be refused with `{names}` and `{fix}`, got: {other}",
            dir.display()
        )),
        Ok(_) => Err(format!(
            "a scratch chain at {} that the view can write was admitted",
            dir.display()
        )),
    }
}

/// The runtime for a boot whose views run as `uid`.
fn drop_prepare_as(
    host: &Host,
    scratch: &Path,
    entry: &Path,
    uid: u32,
) -> Result<NodeRuntime, NodeError> {
    NodeRuntime::prepare(
        scratch,
        &host.node,
        &host.shim,
        entry,
        BootIdentity {
            privileges: Privileges::DropTo(uid),
            init_uid: rustix::process::geteuid().as_raw(),
        },
    )
}

fn an_untouched_bootstrap_directory_starts_and_serves(host: &Host) -> Result<(), String> {
    let (root, entry) = fixture("untouched")?;
    let runtime = common::prepare(host, &root.join("boot"), &entry)?;
    runtime.verify_pins().map_err(|err| err.to_string())?;
    let mut launched = common::launch(&runtime, &root.join("work"), common::swapped_env())?;
    launched.wire.ready()?;
    launched.wire.send(&common::head("GET", "/", &[]), 1)?;
    let reply = launched.wire.reply(1)?;
    common::kill_and_reap(launched.pid);
    if reply.status != 200 || reply.body != b"ok".to_vec() {
        return Err(format!(
            "an untouched bootstrap did not serve: status {} body {:?}",
            reply.status,
            String::from_utf8_lossy(&reply.body)
        ));
    }
    Ok(())
}

/// The parent's check runs first, so a swap after the verification and before the fork
/// is caught before any process exists.
fn a_swap_before_the_fork_is_refused_and_never_loaded(host: &Host) -> Result<(), String> {
    let (root, entry) = fixture("swap-before-fork")?;
    let runtime = common::prepare(host, &root.join("boot"), &entry)?;
    runtime.verify_pins().map_err(|err| err.to_string())?;
    let marker = root.join("marker-before-fork");
    swap_directory(&bootstrap_dir(&runtime)?, &marked_source(&marker))?;
    expect_bootstrap_replaced(runtime.verify_pins())?;
    match common::launch(&runtime, &root.join("work"), common::swapped_env()) {
        Err(reason) if reason.contains("replaced after boot") => {}
        Err(reason) => return Err(format!("the fork refused for the wrong reason: {reason}")),
        Ok(launched) => {
            common::kill_and_reap(launched.pid);
            return Err("a view forked from a swapped bootstrap directory".to_owned());
        }
    }
    reject_marker(&marker)
}

/// The window the parent cannot close: the swap happens after the parent's check and
/// before the child's exec, from the forker's hook. The child re-checks the directory
/// before `execveat` and refuses, naming the directory, and no `READY` is sent.
fn a_swap_between_the_verify_and_the_exec_is_refused_by_the_child(
    host: &Host,
) -> Result<(), String> {
    let (root, entry) = fixture("swap-before-exec")?;
    let runtime = common::prepare(host, &root.join("boot"), &entry)?;
    runtime.verify_pins().map_err(|err| err.to_string())?;
    let dir = bootstrap_dir(&runtime)?;
    let marker = root.join("marker-before-exec");
    let swap_failure: RefCell<Option<String>> = RefCell::new(None);
    let swap = || {
        if let Err(err) = swap_directory(&dir, &marked_source(&marker)) {
            *swap_failure.borrow_mut() = Some(err);
        }
    };
    let mut launched =
        common::launch_hooked(&runtime, &root.join("work"), common::swapped_env(), &swap)?;
    if let Some(err) = swap_failure.into_inner() {
        return Err(format!("the swap itself failed: {err}"));
    }
    let status = common::wait_exit(launched.pid, common::WAIT_LIMIT)?;
    let text = common::stderr_text(launched.stderr);
    if status.code() != Some(1) {
        return Err(format!("expected exit 1, got {status}: {text}"));
    }
    if !text.contains("bootstrap directory") || !text.contains("replaced after boot") {
        return Err(format!(
            "the child's refusal does not name the directory: {text}"
        ));
    }
    match launched.wire.recv() {
        Err(closed) if closed.contains("closed") => {}
        other => return Err(format!("a view that refused sent: {other:?}")),
    }
    reject_marker(&marker)
}

/// The swap after the child's check. The hook cannot fire there: the child's check and
/// `node`'s reads run in the child after the fork, and the parent has no point to
/// synchronise on between them. So the rename lands after `launch` returns, and it
/// either beats the child's check or follows it. Both are asserted, and neither may run
/// the swapped module: if the child's check passed first, `node` resolved and read the
/// pinned module through `bootstrap.old` and served `ok`; if the rename came first, the
/// child refused, naming the directory.
fn a_swap_after_the_fork_never_loads_the_swapped_module(host: &Host) -> Result<(), String> {
    let (root, entry) = fixture("swap-after-fork")?;
    let runtime = common::prepare(host, &root.join("boot"), &entry)?;
    runtime.verify_pins().map_err(|err| err.to_string())?;
    let dir = bootstrap_dir(&runtime)?;
    let marker = root.join("marker-after-fork");
    let mut launched = common::launch(&runtime, &root.join("work"), common::swapped_env())?;
    swap_directory(&dir, &marked_source(&marker))?;
    match launched.wire.ready() {
        Ok(()) => {
            launched.wire.send(&common::head("GET", "/", &[]), 1)?;
            let reply = launched.wire.reply(1)?;
            common::kill_and_reap(launched.pid);
            if reply.status != 200 || reply.body != b"ok".to_vec() {
                return Err(format!(
                    "the pinned module did not serve after the swap: status {} body {:?}",
                    reply.status,
                    String::from_utf8_lossy(&reply.body)
                ));
            }
        }
        Err(ready_err) => {
            let status = common::wait_exit(launched.pid, common::WAIT_LIMIT)?;
            let text = common::stderr_text(launched.stderr);
            if status.code() != Some(1) || !text.contains("bootstrap directory") {
                return Err(format!(
                    "neither the pinned module served nor the child named the directory (ready: {ready_err}; exit {status}): {text}"
                ));
            }
        }
    }
    reject_marker(&marker)
}

/// The directory is its own pin: a mode change alone, with every file byte, inode and
/// ctime left as the boot wrote them, is refused and named `bootstrap directory`. The
/// files were written before the directory was pinned, so this covers `view.mjs` too.
fn a_directory_change_alone_is_refused_and_named(host: &Host) -> Result<(), String> {
    let (root, entry) = fixture("dir-alone")?;
    let runtime = common::prepare(host, &root.join("boot"), &entry)?;
    runtime.verify_pins().map_err(|err| err.to_string())?;
    let dir = bootstrap_dir(&runtime)?;
    set_mode(&dir, 0o755)?;
    match runtime.verify_pins() {
        Err(NodeError::Replaced {
            what: "bootstrap directory",
            path,
            ..
        }) if path == dir => Ok(()),
        Err(other) => Err(format!("expected the directory to be named, got: {other}")),
        Ok(()) => Err("a directory whose mode changed passed verification".to_owned()),
    }
}

/// A scratch the view uid can write (other-writable here) is refused, naming the folder
/// and the `chmod` that fixes it.
fn drop_to_refuses_a_scratch_the_view_uid_can_write(host: &Host) -> Result<(), String> {
    let (root, entry) = fixture("drop-scratch")?;
    let scratch = root.join("boot");
    blastit_testkit::fs::create_dirs(&scratch).map_err(|err| err.to_string())?;
    set_mode(&scratch, 0o777)?;
    expect_refused_scratch(
        drop_prepare_as(host, &scratch, &entry, other_uid()),
        &scratch,
        "chmod o-w",
        "is other-writable",
    )
}

/// An ancestor of the scratch the view uid can write is refused, and the refusal names
/// that ancestor rather than the scratch below it.
fn drop_to_refuses_an_ancestor_the_view_uid_can_write(host: &Host) -> Result<(), String> {
    let (root, entry) = fixture("drop-ancestor")?;
    let ancestor = root.join("open");
    blastit_testkit::fs::create_dirs(&ancestor).map_err(|err| err.to_string())?;
    set_mode(&ancestor, 0o777)?;
    let scratch = ancestor.join("boot");
    blastit_testkit::fs::create_dirs(&scratch).map_err(|err| err.to_string())?;
    expect_refused_scratch(
        drop_prepare_as(host, &scratch, &entry, other_uid()),
        &ancestor,
        "chmod o-w",
        "is other-writable",
    )
}

/// The owner branch: a scratch the view uid owns is refused whatever its mode. The view
/// uid is this process's own uid, so the case needs no root.
fn drop_to_refuses_a_scratch_the_view_uid_owns(host: &Host) -> Result<(), String> {
    let (root, entry) = fixture("drop-owner")?;
    let scratch = root.join("boot");
    blastit_testkit::fs::create_dirs(&scratch).map_err(|err| err.to_string())?;
    set_mode(&scratch, 0o755)?;
    let me = rustix::process::getuid().as_raw();
    expect_refused_scratch(
        drop_prepare_as(host, &scratch, &entry, me),
        &scratch,
        "chown root",
        "is owned by uid",
    )
}

/// A sticky folder in the chain that the view uid can write is named as unfixable by
/// `chmod`, with the data-directory fix, and not with `chmod o-w`.
fn drop_to_names_a_sticky_folder_as_unfixable_by_chmod(host: &Host) -> Result<(), String> {
    let (root, entry) = fixture("drop-sticky")?;
    let sticky = root.join("sticky");
    blastit_testkit::fs::create_dirs(&sticky).map_err(|err| err.to_string())?;
    set_mode(&sticky, 0o1777)?;
    let scratch = sticky.join("boot");
    blastit_testkit::fs::create_dirs(&scratch).map_err(|err| err.to_string())?;
    let uid = other_uid();
    let me = rustix::process::getuid().as_raw();
    match drop_prepare_as(host, &scratch, &entry, uid) {
        Err(NodeError::Refused {
            what: "scratch",
            path,
            reason,
        }) if path == sticky => {
            let expected = format!(
                "is a sticky folder that uid {uid} can write (mode 1777, owned by uid {me}), so chmod cannot fix it. Fix: point the data directory under a folder that root owns and no other user can write, {STICKY_FIX}"
            );
            if reason == expected {
                Ok(())
            } else {
                Err(format!(
                    "the sticky refusal is worded differently: {reason}"
                ))
            }
        }
        Err(other) => Err(format!(
            "expected the sticky folder to be refused, got: {other}"
        )),
        Ok(_) => Err("a sticky folder the view uid can write was admitted".to_owned()),
    }
}

/// The allowed twin: the same layout with a folder the view uid cannot write is
/// admitted, and its pins hold.
fn drop_to_admits_a_scratch_chain_the_view_uid_cannot_write(host: &Host) -> Result<(), String> {
    let (root, entry) = fixture("drop-clean")?;
    let ancestor = root.join("closed");
    blastit_testkit::fs::create_dirs(&ancestor).map_err(|err| err.to_string())?;
    set_mode(&ancestor, 0o755)?;
    let scratch = ancestor.join("boot");
    blastit_testkit::fs::create_dirs(&scratch).map_err(|err| err.to_string())?;
    drop_prepare_as(host, &scratch, &entry, other_uid())
        .map_err(|err| format!("a scratch chain the view uid cannot write was refused: {err}"))?
        .verify_pins()
        .map_err(|err| err.to_string())
}
