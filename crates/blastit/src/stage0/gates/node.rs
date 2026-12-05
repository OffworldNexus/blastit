//! `entrypoint node` at stage 0 (`ADR-0018` §4, §6): the Node binary, its
//! version, and the prebuilt entry.
//!
//! Stage 0 starts no Node process here except `node --version`, which runs with
//! an empty environment, so the answer is the binary's own and not whatever the
//! operator's environment would load. Nothing is built: a missing or stale entry
//! is refused with the build to run (see [`build`]). A deployment also refuses a
//! binary or entry another uid could replace, before it probes anything.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use blastit_manifest::Manifest;

use super::NodeScope;
use super::provenance::{object_is_protected, tree_is_protected};
use crate::config::Config;
use crate::stage0::current_uid;

mod build;

/// The oldest Node a boot accepts: 22, 24 and 26 are the supported lines
/// (`ADR-0018` §4).
const MIN_MAJOR: u32 = 22;

/// The fixed directories a production boot looks in for `node` (`ADR-0018` §4).
const FIXED_DIRS: [&str; 2] = ["/usr/local/bin", "/usr/bin"];

/// The sentence a boot prints once every gate passes: the entry is declared, and
/// this build has no Node view to hand it to yet (`ADR-0018` §5).
pub(crate) fn node_not_served(manifest: &Manifest) -> Option<String> {
    manifest.node().map(|node| {
        format!(
            "entrypoint node {:?}: Node views are not served by this build yet",
            node.entry
        )
    })
}

/// The gate for `entrypoint node`: `None` when the file declares none or every
/// check passes, otherwise the one sentence that says what to fix.
///
/// The order is the order an operator can act on: the binary (`BLASTIT_NODE`, or
/// the candidate the scope searches), the deployment's provenance of it and of
/// the entry, its major version, and then the entry's freshness.
pub(crate) fn node_refusal(
    config: &Config,
    manifest: &Manifest,
    scope: NodeScope,
) -> Option<String> {
    let node = manifest.node()?;
    let binary = match resolve(config.node.as_deref(), scope) {
        Ok(binary) => binary,
        Err(message) => return Some(message),
    };
    if scope == NodeScope::Deployment
        && let Err(message) = provenance(config, &binary, &node.entry)
    {
        return Some(message);
    }
    if let Err(message) = require_version(&binary) {
        return Some(message);
    }
    if scope != NodeScope::Development
        && let Err(message) = build::check(&config.manifest_dir, &node.entry)
    {
        return Some(message);
    }
    None
}

/// `ADR-0018` §4, `R7`: in a deployment, the Node binary, the Blastfile's
/// directory and the entry are owned by root or init's uid and are not writable
/// by any other uid. This is the same pair of decisions the PHP gate asks, so a
/// route uid cannot swap `node` or the handler under a running boot.
///
/// An entry that does not exist yet is left to the freshness check, which names
/// the build to run; inspecting it here would print a less useful refusal.
fn provenance(config: &Config, binary: &Path, entry: &str) -> Result<(), String> {
    let init_uid = current_uid();
    object_is_protected(init_uid, "the node binary", binary)?;
    tree_is_protected(init_uid, &config.manifest_dir)?;
    let entry_path = config.manifest_dir.join(entry);
    if entry_path.exists() {
        tree_is_protected(init_uid, &entry_path)?;
    }
    Ok(())
}

/// The Node binary to probe: `BLASTIT_NODE` when set (the only candidate then),
/// otherwise the first `node` the scope searches.
fn resolve(override_path: Option<&Path>, scope: NodeScope) -> Result<PathBuf, String> {
    if let Some(path) = override_path {
        return if is_executable(path) {
            Ok(path.to_path_buf())
        } else {
            Err(format!(
                "BLASTIT_NODE: {} does not exist or is not an executable file; point it at Node \
                 {MIN_MAJOR} or later",
                path.display()
            ))
        };
    }
    candidates(scope)
        .into_iter()
        .find(|path| is_executable(path))
        .ok_or_else(|| {
            let where_to_look = match scope {
                NodeScope::Deployment => "in /usr/local/bin or /usr/bin",
                NodeScope::Development | NodeScope::Check => "on PATH",
            };
            format!(
                "no node found {where_to_look}: install Node {MIN_MAJOR} or later, or set \
                 BLASTIT_NODE to its path"
            )
        })
}

/// The `node` paths the scope looks at, in the order they are tried.
///
/// A `PATH` entry that is empty or relative is never searched: the binary the
/// probe reads must be the binary the boot runs, and a relative directory would
/// resolve against whatever the working directory is at the moment of the run.
fn candidates(scope: NodeScope) -> Vec<PathBuf> {
    match scope {
        NodeScope::Deployment => FIXED_DIRS
            .iter()
            .map(|dir| Path::new(dir).join("node"))
            .collect(),
        NodeScope::Development | NodeScope::Check => std::env::var_os("PATH")
            .map(|path| {
                std::env::split_paths(&path)
                    .filter(|dir| dir.is_absolute())
                    .map(|dir| dir.join("node"))
                    .collect()
            })
            .unwrap_or_default(),
    }
}

/// True for a regular file with an execute bit.
fn is_executable(path: &Path) -> bool {
    std::fs::metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// Runs `binary --version` with an empty environment and refuses anything below
/// [`MIN_MAJOR`], naming the version it saw and `BLASTIT_NODE` as the way out.
fn require_version(binary: &Path) -> Result<(), String> {
    let answer = Command::new(binary)
        .arg("--version")
        .env_clear()
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string());
    match answer.as_deref().and_then(major_of) {
        Some(major) if major >= MIN_MAJOR => Ok(()),
        Some(_) => Err(format!(
            "node at {} is {}; Node {MIN_MAJOR} or later is required: install Node \
             {MIN_MAJOR} or later, or set BLASTIT_NODE to a Node {MIN_MAJOR}+ binary",
            binary.display(),
            answer.unwrap_or_default()
        )),
        None => Err(format!(
            "node at {} did not print a Node version for `--version`: install Node \
             {MIN_MAJOR} or later, or set BLASTIT_NODE to its path",
            binary.display()
        )),
    }
}

/// The major version of a `vMAJOR.MINOR.PATCH` line, or `None` for anything
/// else.
fn major_of(version: &str) -> Option<u32> {
    version
        .strip_prefix('v')?
        .split('.')
        .next()?
        .parse::<u32>()
        .ok()
}
