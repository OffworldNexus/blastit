//! Critical: nothing a Node view's bootstrap runs is opened by name after the boot's
//! checks (ADR-0018 point 4, #507).
//!
//! Real `node`, real addon, real `view.chan`. The bootstrap is one module sealed in a
//! memfd, and the napi shim is a sealed copy of the file the boot verified, so neither
//! has a name a same-uid swap could reach. These cases hold that:
//!
//! - an untouched boot serves, on every Node major the host has;
//! - from inside the running view, the sealed bootstrap and the sealed shim refuse
//!   every write, truncation and rewrite (the oracle entry tries each one);
//! - a shim swapped by name, or rewritten in place (the view's own uid owns the file),
//!   after the child's last check and before `node` loads it, is never the code that
//!   runs: the view serves the shim the boot verified;
//! - a shim rewritten in place before the fork is refused by the boot's pin, naming it.
//!
//! The entry is deliberately still loaded by name: it is the application's own tree,
//! not part of the bootstrap. Its file is covered by the entry pin and the owner rule
//! (`critical_node_spawn`, `critical_pin_routes`), not by this suite.

mod common;

use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use blastit_sys::child::child_exit;
use blastit_view_node::NodeRuntime;
use common::{Case, Host, Launched};

const CASES: &[(&str, Case)] = &[
    ("an_untouched_boot_serves", an_untouched_boot_serves),
    (
        "the_sealed_bootstrap_and_shim_refuse_every_write_from_inside_the_view",
        the_sealed_bootstrap_and_shim_refuse_every_write_from_inside_the_view,
    ),
    (
        "a_swapped_shim_name_is_never_loaded",
        a_swapped_shim_name_is_never_loaded,
    ),
    (
        "a_shim_rewritten_in_place_after_the_check_still_serves_the_original",
        a_shim_rewritten_in_place_after_the_check_still_serves_the_original,
    ),
    (
        "a_shim_rewritten_in_place_before_the_fork_is_refused_and_named",
        a_shim_rewritten_in_place_before_the_fork_is_refused_and_named,
    ),
];

const OK_ENTRY: &str = "export default { fetch: () => new Response('ok') };\n";

/// The entry that attacks the sealed objects from inside the view. It finds every
/// memory file this view holds whose name carries `blastit-` (the bootstrap and the
/// shim), and for each one tries to open it for writing, write, truncate and rewrite
/// it through its `/proc/self/fd` spelling. It answers one line per memory file, with
/// the error code of each attempt (`ok` means the write went through).
const ORACLE_ENTRY: &str = r#"import { closeSync, ftruncateSync, openSync, readdirSync, readlinkSync, writeFileSync, writeSync } from 'node:fs';

const code = (err) => err?.code ?? err?.name ?? 'error';

function attack(fd, target) {
  const path = `/proc/self/fd/${fd}`;
  const result = { open: 'ok', write: 'not-opened', truncate: 'not-opened', rewrite: 'ok' };
  let handle = null;
  try {
    handle = openSync(path, 'r+');
  } catch (err) {
    result.open = code(err);
  }
  if (handle !== null) {
    try {
      writeSync(handle, 'x', 0);
      result.write = 'ok';
    } catch (err) {
      result.write = code(err);
    }
    try {
      ftruncateSync(handle, 0);
      result.truncate = 'ok';
    } catch (err) {
      result.truncate = code(err);
    }
    closeSync(handle);
  }
  try {
    writeFileSync(path, 'x');
  } catch (err) {
    result.rewrite = code(err);
  }
  return `memfd ${target} open=${result.open} write=${result.write} truncate=${result.truncate} rewrite=${result.rewrite}`;
}

export default {
  fetch() {
    const lines = [];
    for (const fd of readdirSync('/proc/self/fd')) {
      let target;
      try {
        target = readlinkSync(`/proc/self/fd/${fd}`);
      } catch {
        continue;
      }
      if (target.startsWith('/memfd:blastit-')) lines.push(attack(fd, target));
    }
    return new Response(`${lines.join('\n')}\n`);
  },
};
"#;

/// The memory files the oracle must find (their `memfd_create` names, see
/// `bootstrap::MEMFD_NAME` and `runtime::SHIM_MEMFD_NAME`).
const SEALED: [&str; 2] = ["blastit-view-bootstrap", "blastit-napi-shim"];

/// What a swapped shim holds: not an addon, so loading it by name cannot succeed.
const SWAPPED_SHIM: &str = "SWAPPED-SHIM-BYTES: not a Node addon\n";

/// The exit status a seam uses when its own swap fails, so the verdict says so.
const SWAP_FAILED: i32 = 97;

fn main() {
    match common::hosts() {
        Ok(hosts) => common::run_all(CASES, &hosts),
        Err(reason) => {
            println!("FAIL host: {reason}");
            std::process::exit(1);
        }
    }
}

/// A fresh scratch root with the entry written under `app/`.
fn fixture(name: &str) -> Result<(PathBuf, PathBuf), String> {
    let root = common::scratch(name)?;
    let entry = root.join("app/entry.mjs");
    common::write_file(&entry, OK_ENTRY)?;
    Ok((root, entry))
}

/// A copy of the host's shim under `root`, so a case rewrites its own file.
fn copy_shim(host: &Host, root: &Path) -> Result<PathBuf, String> {
    let dir = root.join("bin");
    blastit_testkit::fs::create_dirs(&dir)
        .map_err(|err| format!("create {}: {err}", dir.display()))?;
    let shim = dir.join("shim.node");
    fs::copy(&host.shim, &shim).map_err(|err| format!("copy {}: {err}", host.shim.display()))?;
    Ok(shim)
}

/// Puts `source` at `path` as a new file: the name is removed first, so the file that
/// was there is replaced and never rewritten in place.
fn plant(path: &Path, source: &str) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(format!("remove {}: {err}", path.display())),
    }
    fs::write(path, source).map_err(|err| format!("write {}: {err}", path.display()))
}

/// [`plant`] inside a seam: a swap that fails ends the child with [`SWAP_FAILED`], so
/// the verdict names the failed swap instead of a boot that never ran it.
fn plant_or_exit(path: &Path, source: &str) {
    if let Err(err) = plant(path, source) {
        child_exit(&format!("the swap failed: {err}"), SWAP_FAILED);
    }
}

/// Replaces the content of `path` in place, through its own inode: the same file, a
/// new length and a new change time.
fn rewrite_in_place(path: &Path, source: &str) -> Result<(), String> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .mode(0o644)
        .open(path)
        .map_err(|err| format!("open {}: {err}", path.display()))?;
    file.write_all(source.as_bytes())
        .map_err(|err| format!("write {}: {err}", path.display()))
}

/// [`rewrite_in_place`] inside a seam, with the same failure handling as [`plant_or_exit`].
fn rewrite_in_place_or_exit(path: &Path, source: &str) {
    if let Err(err) = rewrite_in_place(path, source) {
        child_exit(&format!("the swap failed: {err}"), SWAP_FAILED);
    }
}

/// `GET /` through the launched view: the pinned code answers `ok`. Returns the body
/// of the answer, which the caller may check further.
fn ask(launched: Launched) -> Result<Vec<u8>, String> {
    let Launched {
        pid,
        mut wire,
        stdout: _stdout,
        stderr,
    } = launched;
    match wire.ready() {
        Ok(()) => {
            wire.send(&common::head("GET", "/", &[]), 1)?;
            let reply = wire.reply(1);
            common::kill_and_reap(pid);
            let reply = reply?;
            if reply.status == 200 {
                Ok(reply.body)
            } else {
                Err(format!(
                    "the view did not answer 200: status {} body {:?}",
                    reply.status,
                    String::from_utf8_lossy(&reply.body)
                ))
            }
        }
        Err(ready) => {
            let status = common::wait_exit(pid, common::WAIT_LIMIT)?;
            let text = common::stderr_text(stderr);
            Err(format!(
                "the view did not serve (ready: {ready}; exit {status}): {text}"
            ))
        }
    }
}

/// Boots `runtime` with `swap` run in the child after its last check, then asks the
/// view for `/`, which must answer the original `ok`.
fn boot_across_swap(runtime: &NodeRuntime, root: &Path, swap: &dyn Fn()) -> Result<(), String> {
    let launched = common::launch_gated(
        runtime,
        &root.join("work"),
        common::swapped_env(),
        &|| {},
        Some(swap),
    )?;
    let body = ask(launched)?;
    if body == b"ok" {
        Ok(())
    } else {
        Err(format!(
            "the view answered, but not with the pinned code: {:?}",
            String::from_utf8_lossy(&body)
        ))
    }
}

fn an_untouched_boot_serves(host: &Host) -> Result<(), String> {
    let (root, entry) = fixture("untouched")?;
    let shim = copy_shim(host, &root)?;
    let runtime = common::prepare_shim(host, &entry, &shim)?;
    runtime.verify_pins().map_err(|err| err.to_string())?;
    let body = ask(common::launch(
        &runtime,
        &root.join("work"),
        common::swapped_env(),
    )?)?;
    if body == b"ok" {
        Ok(())
    } else {
        Err(format!("an untouched boot answered {body:?}"))
    }
}

/// The oracle: from inside the view, the sealed bootstrap and the sealed shim refuse
/// every write. Each memory file's line must show `write`, `truncate` and `rewrite`
/// refused with `EPERM` or `EACCES`, and both files must be there to be attacked.
fn the_sealed_bootstrap_and_shim_refuse_every_write_from_inside_the_view(
    host: &Host,
) -> Result<(), String> {
    let (root, entry) = fixture("oracle")?;
    common::write_file(&entry, ORACLE_ENTRY)?;
    let shim = copy_shim(host, &root)?;
    let runtime = common::prepare_shim(host, &entry, &shim)?;
    let launched = common::launch(&runtime, &root.join("work"), common::swapped_env())?;
    let body = String::from_utf8_lossy(&ask(launched)?).into_owned();
    let lines: Vec<&str> = body.lines().collect();
    for name in SEALED {
        let Some(line) = lines.iter().find(|line| line.contains(name)) else {
            return Err(format!("the view holds no sealed {name}: {body}"));
        };
        for key in ["write", "truncate", "rewrite"] {
            let refused = line
                .split_whitespace()
                .find_map(|token| token.strip_prefix(&format!("{key}=")))
                .is_some_and(|code| code == "EPERM" || code == "EACCES");
            if !refused {
                return Err(format!("{key} reached the sealed {name}: {line}"));
            }
        }
    }
    Ok(())
}

/// The shim swapped by name after the child's check: the boot holds the file it
/// verified, so the replacement is never loaded and the original answers.
fn a_swapped_shim_name_is_never_loaded(host: &Host) -> Result<(), String> {
    let (root, entry) = fixture("swap-shim")?;
    let shim = copy_shim(host, &root)?;
    let runtime = common::prepare_shim(host, &entry, &shim)?;
    let swap = || plant_or_exit(&shim, SWAPPED_SHIM);
    boot_across_swap(&runtime, &root, &swap)
}

/// The shim rewritten in place (the same inode, as the view's own uid) after the
/// child's last check and before `node` loads it. The view must still serve the shim
/// the boot verified, and the rewrite must have landed, so the case is not vacuous.
fn a_shim_rewritten_in_place_after_the_check_still_serves_the_original(
    host: &Host,
) -> Result<(), String> {
    let (root, entry) = fixture("in-place-after-check")?;
    let shim = copy_shim(host, &root)?;
    let runtime = common::prepare_shim(host, &entry, &shim)?;
    let swap = || rewrite_in_place_or_exit(&shim, SWAPPED_SHIM);
    let served = boot_across_swap(&runtime, &root, &swap);
    let landed = fs::read(&shim).map_err(|err| format!("read {}: {err}", shim.display()))?;
    if landed != SWAPPED_SHIM.as_bytes() {
        return Err("the in-place rewrite did not land on the shim".to_owned());
    }
    served
}

/// The shim rewritten in place before the fork: the boot's pin judges it by name
/// before any child exists, and refuses, naming the shim and not the rewritten bytes.
fn a_shim_rewritten_in_place_before_the_fork_is_refused_and_named(
    host: &Host,
) -> Result<(), String> {
    let (root, entry) = fixture("in-place-before-fork")?;
    let shim = copy_shim(host, &root)?;
    let runtime = common::prepare_shim(host, &entry, &shim)?;
    rewrite_in_place(&shim, SWAPPED_SHIM)?;
    match common::launch(&runtime, &root.join("work"), common::swapped_env()) {
        Err(reason)
            if reason.contains("shim")
                && reason.contains("was replaced after boot")
                && !reason.contains("SWAPPED-SHIM") =>
        {
            Ok(())
        }
        Err(reason) => Err(format!("the fork refused for the wrong reason: {reason}")),
        Ok(launched) => {
            common::kill_and_reap(launched.pid);
            Err("a view forked from a rewritten shim".to_owned())
        }
    }
}
