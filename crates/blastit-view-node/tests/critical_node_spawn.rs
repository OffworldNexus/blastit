//! Critical: a Node view's identity, environment and pins (ADR-0018 points 1, 4
//! and 5, and node2shell items 1, 3 and 6).
//!
//! Real `node`, real addon, real `view.chan` over `UnixStream::pair()`. Every
//! refusal is checked for the file it names and the fix it gives. A host with no
//! `node` 22 or newer fails the suite, naming `BLASTIT_NODE` and the install
//! command: it never passes silently.
//!
//! `DropTo` needs uid 0 to change identity, but its owner rule is a pure check on
//! the file's owner, so it is exercised unprivileged too: this boot's own uid is
//! the view uid, which must refuse a file it owns.

mod common;

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use blastit_view_node::{BootIdentity, NodeError, NodeRuntime};
use common::{Case, Host};

const CASES: &[(&str, Case)] = &[
    (
        "ownership_and_entry_names_refuse_before_boot",
        ownership_and_entry_names_refuse_before_boot,
    ),
    (
        "a_pinned_file_the_boot_owns_is_admitted_for_a_view_uid",
        a_pinned_file_the_boot_owns_is_admitted_for_a_view_uid,
    ),
    (
        "a_writable_node_is_admitted_shared_and_refused_by_drop_to_by_its_mode",
        a_writable_node_is_admitted_shared_and_refused_by_drop_to_by_its_mode,
    ),
    (
        "shared_still_refuses_a_directory",
        shared_still_refuses_a_directory,
    ),
    (
        "pins_refuse_a_replaced_node_shim_bootstrap_or_entry",
        pins_refuse_a_replaced_node_shim_bootstrap_or_entry,
    ),
    (
        "the_view_environment_holds_no_credential",
        the_view_environment_holds_no_credential,
    ),
    (
        "request_input_cannot_change_node_or_its_loader",
        request_input_cannot_change_node_or_its_loader,
    ),
    (
        "a_missing_export_is_refused_before_the_barrier",
        a_missing_export_is_refused_before_the_barrier,
    ),
    (
        "a_node_that_cannot_be_executed_ends_the_view_with_a_sentence",
        a_node_that_cannot_be_executed_ends_the_view_with_a_sentence,
    ),
    (
        "an_upgrade_export_alone_is_not_an_application",
        an_upgrade_export_alone_is_not_an_application,
    ),
    (
        "handler_wins_over_default_and_both_cross_the_barrier",
        handler_wins_over_default_and_both_cross_the_barrier,
    ),
];

const OK_ENTRY: &str = "export default { fetch: () => new Response('ok') };\n";

const ENV_REPORT: &str = r#"import { readFileSync } from 'node:fs';
export default {
  fetch() {
    const environ = readFileSync('/proc/self/environ', 'utf8').split('\0').filter((entry) => entry !== '');
    const values = [...Object.values(process.env), ...environ];
    return Response.json({
      database_url: process.env.DATABASE_URL ?? null,
      environ_keys: environ.map((entry) => entry.split('=')[0]).sort(),
      leaks: values.some((value) => /hunter2|password|api_key/i.test(value)),
    });
  },
};
"#;

const REQUEST_INPUT: &str = r#"export default {
  fetch() {
    return Response.json({
      node_options: process.env.NODE_OPTIONS ?? null,
      ld_preload: process.env.LD_PRELOAD ?? null,
      exec_argv: process.execArgv,
      proto_gone: ({}).__proto__ === undefined,
    });
  },
};
"#;

/// This process's effective uid: the boot's own uid, passed to every pin as `init_uid`.
fn euid() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// The runtime for `entry` under `privileges`, booted as this process: the owner rule
/// judges every pinned file against this process's own uid.
fn prepare(
    scratch: &Path,
    node: &Path,
    shim: &Path,
    entry: &Path,
    privileges: blastit_sys::child::Privileges,
) -> Result<NodeRuntime, NodeError> {
    NodeRuntime::prepare(
        scratch,
        node,
        shim,
        entry,
        BootIdentity {
            privileges,
            init_uid: euid(),
        },
    )
}

fn main() {
    match common::host() {
        Ok(host) => common::run(CASES, &host),
        Err(reason) => {
            println!("FAIL host: {reason}");
            std::process::exit(1);
        }
    }
}

/// A fresh scratch root with `entry` written, and a boot directory under it. Every
/// mode is set here, not inherited: under a group-writable umask the folders and the
/// entry would otherwise be refused for a mode this fixture never chose.
fn fresh(name: &str, entry_source: &str) -> Result<(PathBuf, PathBuf), String> {
    let root = common::scratch(name)?;
    let app = root.join("app");
    let entry = app.join("entry.mjs");
    common::write_file(&entry, entry_source)?;
    for (path, mode) in [(&root, 0o755), (&app, 0o755), (&entry, 0o644)] {
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
            .map_err(|err| format!("the mode of {}: {err}", path.display()))?;
    }
    Ok((root, entry))
}

fn expect_replaced(result: Result<(), NodeError>, what: &str) -> Result<(), String> {
    match result {
        Err(NodeError::Replaced { what: got, .. }) if got == what => Ok(()),
        Err(other) => Err(format!("expected {what} to be replaced, got: {other}")),
        Ok(()) => Err(format!("{what} was replaced and the pin did not notice")),
    }
}

fn expect_refused(result: Result<NodeRuntime, NodeError>, needle: &str) -> Result<(), String> {
    match result {
        Err(NodeError::Refused { reason, .. }) if reason.contains(needle) => Ok(()),
        Err(other) => Err(format!(
            "expected a refusal naming {needle:?}, got: {other}"
        )),
        Ok(_) => Err(format!("a boot with {needle:?} was admitted")),
    }
}

fn ownership_and_entry_names_refuse_before_boot(host: &Host) -> Result<(), String> {
    let (root, entry) = fresh("names", OK_ENTRY)?;
    let boot = root.join("boot");
    blastit_testkit::fs::create_dirs(&boot).map_err(|err| err.to_string())?;
    let prepare_entry = |entry: &Path| {
        prepare(
            &boot,
            &host.node,
            &host.shim,
            entry,
            blastit_sys::child::Privileges::Shared,
        )
    };
    expect_refused(prepare_entry(&root.join("app/../escape.mjs")), "`..`")?;
    let text = root.join("app/entry.txt");
    common::write_file(&text, OK_ENTRY)?;
    expect_refused(prepare_entry(&text), "must end in .mjs")?;
    expect_refused(prepare_entry(Path::new("app/entry.mjs")), "absolute")?;
    fs::set_permissions(&entry, fs::Permissions::from_mode(0o664))
        .map_err(|err| err.to_string())?;
    // `Shared` admits a group-writable entry (the stage-0 advisory names it); a
    // deployment's `DropTo` refuses it, so the refusal is asserted under that mode.
    // `host.node` is `0755` (see `common::sealed_node`), so the entry is the only
    // group-writable file this boot can name.
    expect_refused(
        prepare(
            &boot,
            &host.node,
            &host.shim,
            &entry,
            blastit_sys::child::Privileges::DropTo(other_uid()),
        ),
        "group- or other-writable",
    )
}

/// A uid that is not this boot's: the owner rule is never what refuses here.
fn other_uid() -> u32 {
    rustix::process::getuid().as_raw().wrapping_add(1)
}

/// R7 for the `node` binary under the two modes (`ADR-0018` §4). `dev` runs every
/// view as this boot's uid, so `Shared` admits any mode of `node`. A deployment's
/// `DropTo` admits only what root alone can write: `0755` and a `0775` whose group
/// is root's are admitted, and `0775` for a non-root group, `0777` and `0757` are
/// refused, each with its fix. The copy's group is the caller's: a non-root caller
/// gets a non-root group (the refusal arm), and only a root caller gets gid 0 (the
/// admission arm).
fn a_writable_node_is_admitted_shared_and_refused_by_drop_to_by_its_mode(
    host: &Host,
) -> Result<(), String> {
    let (root, entry) = fresh("writable-node", OK_ENTRY)?;
    let node = root.join("node-writable");
    fs::copy(&host.node, &node).map_err(|err| err.to_string())?;
    let gid = fs::metadata(&node).map_err(|err| err.to_string())?.gid();
    let me = euid();
    let cases = [
        (
            0o775,
            format!("is writable by group {gid} (mode 775, owned by uid {me}). Fix: chmod g-w "),
        ),
        (
            0o777,
            format!("is other-writable (mode 777, owned by uid {me}). Fix: chmod go-w "),
        ),
        (
            0o757,
            format!("is other-writable (mode 757, owned by uid {me}). Fix: chmod go-w "),
        ),
    ];
    for (mode, needle) in cases {
        fs::set_permissions(&node, fs::Permissions::from_mode(mode))
            .map_err(|err| err.to_string())?;
        let shared = root.join(format!("boot-shared-{mode:o}"));
        blastit_testkit::fs::create_dirs(&shared).map_err(|err| err.to_string())?;
        let runtime = prepare(
            &shared,
            &node,
            &host.shim,
            &entry,
            blastit_sys::child::Privileges::Shared,
        )
        .map_err(|err| format!("Shared refused a {mode:o} node: {err}"))?;
        runtime.verify_pins().map_err(|err| err.to_string())?;
        let drop = root.join(format!("boot-drop-{mode:o}"));
        blastit_testkit::fs::create_dirs(&drop).map_err(|err| err.to_string())?;
        let dropped = prepare(
            &drop,
            &node,
            &host.shim,
            &entry,
            blastit_sys::child::Privileges::DropTo(other_uid()),
        );
        if mode == 0o775 && gid == 0 {
            // Root's group: admitted. An unprivileged run cannot give a file gid 0, so
            // this arm runs when the suite is run as root; the production root leg
            // proves the same admission through the real binary.
            dropped
                .map_err(|err| format!("DropTo refused a 0775 node whose group is root's: {err}"))?
                .verify_pins()
                .map_err(|err| err.to_string())?;
        } else {
            expect_refused(dropped, &needle)?;
        }
    }
    // The owner-only-writable `0755` binary is admitted by `DropTo` for any group.
    fs::set_permissions(&node, fs::Permissions::from_mode(0o755)).map_err(|err| err.to_string())?;
    let drop = root.join("boot-drop-755");
    blastit_testkit::fs::create_dirs(&drop).map_err(|err| err.to_string())?;
    prepare(
        &drop,
        &node,
        &host.shim,
        &entry,
        blastit_sys::child::Privileges::DropTo(other_uid()),
    )
    .map_err(|err| format!("DropTo refused a 0755 node: {err}"))?
    .verify_pins()
    .map_err(|err| err.to_string())
}

/// What `Shared` still refuses on its own: a directory, which is not a regular file
/// whatever its owner. The owner rule itself (#383 A) is proved with real files by
/// `critical_pin_routes` (route uids, root-run legs) and `entry_owner`. Owners are
/// not asserted here: a host's `/proc/version` is not always root's, so no
/// environment-owned file stands in for one.
fn shared_still_refuses_a_directory(host: &Host) -> Result<(), String> {
    let (root, entry) = fresh("shared-refusals", OK_ENTRY)?;
    let boot = root.join("boot");
    blastit_testkit::fs::create_dirs(&boot).map_err(|err| err.to_string())?;
    expect_refused(
        prepare(
            &boot,
            &root,
            &host.shim,
            &entry,
            blastit_sys::child::Privileges::Shared,
        ),
        "is not a regular file",
    )
}

/// The owner rule for `DropTo(uid)` (`ADR-0018` §4, #383 A). The files a boot pins
/// are this boot's own, so they are admitted whichever route uid the view runs as:
/// the rule admits root and init's uid for every route alike. This replaces the old
/// `DropTo(uid)` branch, which refused a file owned by the view's own uid; a file a
/// route uid owns is refused for every route, and `critical_pin_routes` proves that
/// with real files (it needs root to give a file to a route uid).
///
/// `host.node` is the `0755` scratch copy, so the mode rule admits it and the owner
/// rule is the only one the boot is judged by here.
fn a_pinned_file_the_boot_owns_is_admitted_for_a_view_uid(host: &Host) -> Result<(), String> {
    let (root, entry) = fresh("owner", OK_ENTRY)?;
    let boot = root.join("boot");
    blastit_testkit::fs::create_dirs(&boot).map_err(|err| err.to_string())?;
    // Not the caller's uid: the scratch this test made is owned by the caller, and a view
    // uid the caller owns is refused by the scratch chain (see `common::route_uids`).
    let view_uid = common::route_uids::<1>(euid())[0];
    let runtime = prepare(
        &boot,
        &host.node,
        &host.shim,
        &entry,
        blastit_sys::child::Privileges::DropTo(view_uid),
    )
    .map_err(|err| format!("the boot's own files were refused for a view uid: {err}"))?;
    runtime.verify_pins().map_err(|err| err.to_string())
}

fn pins_refuse_a_replaced_node_shim_bootstrap_or_entry(host: &Host) -> Result<(), String> {
    // The entry is rewritten in place at the same size: `st_ctime` is what sees it.
    let (root, entry) = fresh("entry-pin", OK_ENTRY)?;
    let runtime = common::prepare(host, &root.join("boot-entry"), &entry)?;
    runtime.verify_pins().map_err(|err| err.to_string())?;
    std::thread::sleep(Duration::from_millis(20));
    common::write_file(&entry, &OK_ENTRY.replace("ok", "no"))?;
    expect_replaced(runtime.verify_pins(), "entry")?;
    // A fork after the replacement is refused before a process exists.
    let refused = common::launch(&runtime, &root.join("work"), common::swapped_env());
    match refused {
        Err(reason) if reason.contains("replaced after boot") => {}
        Err(reason) => return Err(format!("the fork refused for the wrong reason: {reason}")),
        Ok(launched) => {
            common::kill_and_reap(launched.pid);
            return Err("a view forked from a replaced entry".to_owned());
        }
    }

    // The bootstrap is `0444` in a `0555` directory; a same-owner rewrite must be seen.
    let (root, entry) = fresh("bootstrap-pin", OK_ENTRY)?;
    let runtime = common::prepare(host, &root.join("boot-bs"), &entry)?;
    let bootstrap = runtime.bootstrap_path().to_path_buf();
    let dir = bootstrap
        .parent()
        .ok_or("the bootstrap has no directory")?
        .to_path_buf();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).map_err(|err| err.to_string())?;
    fs::set_permissions(&bootstrap, fs::Permissions::from_mode(0o644))
        .map_err(|err| err.to_string())?;
    std::thread::sleep(Duration::from_millis(20));
    common::write_file(&bootstrap, "process.exit(0);\n")?;
    expect_replaced(runtime.verify_pins(), "bootstrap")?;

    // The shim is replaced by a rename: a new inode under the same path.
    let (root, entry) = fresh("shim-pin", OK_ENTRY)?;
    let shim = root.join("shim-a.node");
    fs::copy(&host.shim, &shim).map_err(|err| err.to_string())?;
    blastit_testkit::fs::create_dirs(&root.join("boot-shim")).map_err(|err| err.to_string())?;
    let runtime = prepare(
        &root.join("boot-shim"),
        &host.node,
        &shim,
        &entry,
        blastit_sys::child::Privileges::Shared,
    )
    .map_err(|err| err.to_string())?;
    let next = root.join("shim-b.node");
    fs::copy(&host.shim, &next).map_err(|err| err.to_string())?;
    fs::rename(&next, &shim).map_err(|err| err.to_string())?;
    expect_replaced(runtime.verify_pins(), "shim")?;

    // The same for `node`: the pinned inode is held, and a path swap is refused.
    let (root, entry) = fresh("node-pin", OK_ENTRY)?;
    let node = root.join("node-a");
    fs::copy(&host.node, &node).map_err(|err| err.to_string())?;
    blastit_testkit::fs::create_dirs(&root.join("boot-node")).map_err(|err| err.to_string())?;
    let runtime = prepare(
        &root.join("boot-node"),
        &node,
        &host.shim,
        &entry,
        blastit_sys::child::Privileges::Shared,
    )
    .map_err(|err| err.to_string())?;
    runtime.verify_pins().map_err(|err| err.to_string())?;
    let next = root.join("node-b");
    fs::copy(&host.node, &next).map_err(|err| err.to_string())?;
    fs::rename(&next, &node).map_err(|err| err.to_string())?;
    expect_replaced(runtime.verify_pins(), "node")
}

fn the_view_environment_holds_no_credential(host: &Host) -> Result<(), String> {
    let (root, entry) = fresh("env", ENV_REPORT)?;
    let runtime = common::prepare(host, &root.join("boot"), &entry)?;
    let mut launched = common::launch(&runtime, &root.join("work"), common::swapped_env())?;
    launched.wire.ready()?;
    launched.wire.send(&common::head("GET", "/env", &[]), 1)?;
    let reply = launched.wire.reply(1)?;
    common::kill_and_reap(launched.pid);
    let body = String::from_utf8_lossy(&reply.body).into_owned();
    if reply.status != 200 {
        return Err(format!("status {} with body {body}", reply.status));
    }
    if !body.contains("\"leaks\":false") {
        return Err(format!("a credential is visible to the app: {body}"));
    }
    if !body.contains("\"database_url\":\"postgres://blastit@/app?host=/run/blastit/proxy.sock\"") {
        return Err(format!(
            "the app does not see the swapped DATABASE_URL: {body}"
        ));
    }
    if body.contains("hunter2") {
        return Err("a password reached the view".to_owned());
    }
    Ok(())
}

fn request_input_cannot_change_node_or_its_loader(host: &Host) -> Result<(), String> {
    let (root, entry) = fresh("request-input", REQUEST_INPUT)?;
    let runtime = common::prepare(host, &root.join("boot"), &entry)?;
    let mut launched = common::launch(&runtime, &root.join("work"), common::swapped_env())?;
    launched.wire.ready()?;
    let headers = [
        ("node-options", "--require /etc/hostname"),
        ("ld-preload", "/tmp/evil.so"),
    ];
    launched.wire.send(&common::head("GET", "/", &headers), 1)?;
    let reply = launched.wire.reply(1)?;
    common::kill_and_reap(launched.pid);
    let body = String::from_utf8_lossy(&reply.body).into_owned();
    let expected = [
        "\"node_options\":null",
        "\"ld_preload\":null",
        "\"exec_argv\":[\"--disable-proto=delete\"]",
        "\"proto_gone\":true",
    ];
    for fragment in expected {
        if !body.contains(fragment) {
            return Err(format!("expected {fragment} in {body}"));
        }
    }
    Ok(())
}

/// Runs `source` as an entry that must be refused: no `READY` ever arrives, the
/// view exits `1`, and its stderr names the exports it found and no secret.
fn refused_before_ready(
    host: &Host,
    name: &str,
    source: &str,
    found: &[&str],
) -> Result<String, String> {
    let (root, entry) = fresh(name, source)?;
    let runtime = common::prepare(host, &root.join("boot"), &entry)?;
    let mut env = common::swapped_env();
    env.push(("API_TOKEN".to_owned(), "hunter2-secret-value".to_owned()));
    let mut launched = common::launch(&runtime, &root.join("work"), env)?;
    // The barrier is never crossed: the channel closes with no frame on it.
    match launched.wire.recv() {
        Err(closed) if closed.contains("closed") => {}
        Err(other) => return Err(format!("expected a closed channel, got: {other}")),
        Ok((id, frame)) => {
            return Err(format!(
                "the view sent {frame:?} on stream {id} before refusing"
            ));
        }
    }
    let status = common::wait_exit(launched.pid, common::WAIT_LIMIT)?;
    let text = common::stderr_text(launched.stderr);
    if status.code() != Some(1) {
        return Err(format!("expected exit 1, got {status}: {text}"));
    }
    for export in found {
        if !text.contains(export) {
            return Err(format!("the refusal does not name `{export}`: {text}"));
        }
    }
    if text.contains("hunter2") {
        return Err(format!("the refusal carries an environment value: {text}"));
    }
    Ok(text)
}

fn a_missing_export_is_refused_before_the_barrier(host: &Host) -> Result<(), String> {
    refused_before_ready(
        host,
        "exports",
        "export const other = 1;\nexport const notHandler = 2;\n",
        &["other", "notHandler"],
    )?;
    // An export that is present but cannot serve is the same refusal, and the
    // sentence names the key it found in the wrong shape.
    let text = refused_before_ready(host, "bad-default", "export default 42;\n", &["default"])?;
    if !text.contains("\"default\" is not a (req, res) function or an object with fetch") {
        return Err(format!(
            "the refusal does not name the wrong export: {text}"
        ));
    }
    Ok(())
}

/// The `node` descriptor is what the child executes (`execveat`, no path). A file
/// that is not executable is pinned like any other, and the exec refuses it: the
/// view ends with one sentence and exit `1`, with no panic and no `READY`.
fn a_node_that_cannot_be_executed_ends_the_view_with_a_sentence(host: &Host) -> Result<(), String> {
    let (root, entry) = fresh("no-exec", OK_ENTRY)?;
    let (node, _dir) = common::sealed_node(&host.node)?;
    fs::set_permissions(&node, fs::Permissions::from_mode(0o644)).map_err(|e| e.to_string())?;
    let boot = root.join("boot");
    blastit_testkit::fs::create_dirs(&boot).map_err(|err| err.to_string())?;
    let runtime = prepare(
        &boot,
        &node,
        &host.shim,
        &entry,
        blastit_sys::child::Privileges::Shared,
    )
    .map_err(|err| err.to_string())?;
    let mut launched = common::launch(&runtime, &root.join("work"), common::swapped_env())?;
    let status = common::wait_exit(launched.pid, common::WAIT_LIMIT)?;
    let text = common::stderr_text(launched.stderr);
    if status.code() != Some(1) {
        return Err(format!("expected exit 1, got {status}: {text}"));
    }
    if !text.contains("exec node") || !text.contains("Permission denied") {
        return Err(format!("the refusal is not the exec's sentence: {text}"));
    }
    match launched.wire.recv() {
        Err(closed) if closed.contains("closed") => Ok(()),
        other => Err(format!("a view that never started sent: {other:?}")),
    }
}

/// A module that only takes websockets has no application: the `upgrade` export
/// never stands in for `handler` or `default`.
fn an_upgrade_export_alone_is_not_an_application(host: &Host) -> Result<(), String> {
    refused_before_ready(
        host,
        "upgrade-only",
        "export function upgrade() {}\n",
        &["upgrade"],
    )
    .map(|_| ())
}

const BOTH_EXPORTS: &str = "export const handler = { fetch: () => new Response('from handler') };\n\
export default { fetch: () => new Response('from default') };\n";

fn handler_wins_over_default_and_both_cross_the_barrier(host: &Host) -> Result<(), String> {
    let (root, entry) = fresh("both", BOTH_EXPORTS)?;
    let runtime = common::prepare(host, &root.join("boot"), &entry)?;
    let mut launched = common::launch(&runtime, &root.join("work"), common::swapped_env())?;
    launched.wire.ready()?;
    launched.wire.send(&common::head("GET", "/", &[]), 1)?;
    let reply = launched.wire.reply(1)?;
    common::kill_and_reap(launched.pid);
    let body = String::from_utf8_lossy(&reply.body).into_owned();
    if body != "from handler" {
        return Err(format!("`handler` must win over `default`, got: {body}"));
    }
    Ok(())
}
