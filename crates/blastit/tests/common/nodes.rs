//! Which Nodes the Node legs run on (`ADR-0018` §4): `BLASTIT_NODE` names the one Node,
//! otherwise the newest `~/.nvm` install of each tested major, otherwise `node` on
//! `PATH`, and a Node under 22 is refused by name. `node_boot.rs` re-exports these.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The Node majors the legs are tested on (`ADR-0018` §4).
const TESTED_MAJORS: [u32; 3] = [22, 24, 26];

/// One Node the legs run on: its path and the version `node --version` names.
pub struct NodeUnderTest {
    pub version: String,
    pub path: PathBuf,
}

/// The Nodes the legs run on, in order (see the module doc), each probed in place.
/// A leg that runs its Node as root stages a copy first and probes that instead
/// (see [`node_candidates`]).
pub fn nodes_under_test() -> Vec<NodeUnderTest> {
    node_candidates()
        .iter()
        .map(|(path, origin)| probe_node(path, origin))
        .collect()
}

/// Where the Nodes the legs run on are, in order, each with the source it was found
/// by. Nothing is executed here: a root leg must stage each copy before it runs one
/// (`deployment.rs`), so the caller's own binary never runs as uid 0.
pub fn node_candidates() -> Vec<(PathBuf, &'static str)> {
    if let Some(explicit) = std::env::var_os("BLASTIT_NODE") {
        return vec![(PathBuf::from(explicit), "BLASTIT_NODE")];
    }
    let mut nvm = Vec::new();
    if let Some(home) = std::env::var_os("HOME") {
        for major in TESTED_MAJORS {
            let root = Path::new(&home).join(".nvm/versions/node");
            if let Some(path) = newest_nvm_install(&root, major) {
                nvm.push(path);
            }
        }
    }
    if nvm.len() == TESTED_MAJORS.len() {
        return nvm.into_iter().map(|path| (path, "~/.nvm")).collect();
    }
    if let Some(path) = node_on_path() {
        return vec![(path, "PATH")];
    }
    panic!(
        "no Node 22 or newer for the legs: set BLASTIT_NODE to a Node 22+ binary, or install \
         Node 22, 24 and 26 with nvm (`nvm install 22 && nvm install 24 && nvm install 26`)"
    );
}

fn newest_nvm_install(root: &Path, major: u32) -> Option<PathBuf> {
    let prefix = format!("v{major}.");
    let mut found: Vec<PathBuf> = fs::read_dir(root)
        .ok()?
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
        .map(|entry| entry.path().join("bin/node"))
        .filter(|path| path.is_file())
        .collect();
    found.sort();
    found.pop()
}

fn node_on_path() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join("node"))
        .find(|candidate| candidate.is_file())
}

/// Runs `node --version` on `path` and refuses anything under Node 22. `origin` is
/// where the path came from, for the message. It runs `path` as the caller, so a root
/// leg passes the staged copy, never the user's binary.
pub fn probe_node(path: &Path, origin: &str) -> NodeUnderTest {
    let output = Command::new(path)
        .arg("--version")
        .output()
        .unwrap_or_else(|err| panic!("run {} --version ({origin}): {err}", path.display()));
    let version = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let major = version
        .strip_prefix('v')
        .and_then(|rest| rest.split('.').next())
        .and_then(|major| major.parse::<u32>().ok());
    assert!(
        major.is_some_and(|major| major >= 22),
        "{origin}: {} reports {version:?}; the legs need Node 22 or newer",
        path.display()
    );
    NodeUnderTest {
        version,
        path: path.to_path_buf(),
    }
}
