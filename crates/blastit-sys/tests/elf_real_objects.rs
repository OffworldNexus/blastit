//! The walks read the objects a real system ships, not only the bytes this crate
//! builds: the system `ls` and a stock `node`.
//!
//! A real object carries a `PT_DYNAMIC` and a `DT_STRTAB` the loader maps, so both
//! must parse, pass the placement checks and read without a panic. Where `readelf`
//! is installed, the search paths the walk returns are compared with the ones
//! `readelf -d` prints, an independent reading of the same entries. `node` is looked
//! up on `PATH` and then under `$HOME/.nvm`; when neither has one the test says so
//! and passes, because a machine without node is not a defect in the reader.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Command;

use blastit_sys::elf::Elf;

/// `DT_RPATH` and `DT_RUNPATH`: the search-path tags the provenance scan reads.
const SEARCH_PATH_TAGS: [u64; 2] = [15, 29];

/// The bound the provenance scan passes for a dynamic array.
const LIMIT: u64 = 1024 * 1024;

/// Reads `path`'s search-path entries through the public reader, in file order.
fn search_paths(path: &Path) -> Result<Vec<String>, String> {
    let file = File::open(path).expect("an object that exists can be opened");
    let mut elf = Elf::parse(file).map_err(|err| format!("parse: {err}"))?;
    elf.dynamic_strings_any(&SEARCH_PATH_TAGS, LIMIT)
        .map_err(|err| format!("walk: {err}"))
}

/// The entries `readelf -d` prints for `path`'s `RPATH`/`RUNPATH` lines, in file
/// order, or `None` when `readelf` is not installed.
fn readelf_search_paths(path: &Path) -> Option<Vec<String>> {
    let output = Command::new("readelf").arg("-d").arg(path).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let entries = text
        .lines()
        .filter(|line| line.contains("Library runpath:") || line.contains("Library rpath:"))
        .filter_map(|line| {
            let open = line.find('[')?;
            let close = line.rfind(']')?;
            line.get(open + 1..close).map(str::to_owned)
        })
        .collect();
    Some(entries)
}

/// Checks the walk's result against `readelf -d`; a note when readelf is absent.
fn agrees_with_readelf(path: &Path, found: &[String]) {
    match readelf_search_paths(path) {
        Some(expected) => assert_eq!(
            found,
            expected.as_slice(),
            "the walk and readelf -d disagree on {}",
            path.display()
        ),
        None => eprintln!(
            "note: readelf is not installed; {} is checked for Ok only",
            path.display()
        ),
    }
}

#[test]
fn the_system_ls_parses_and_its_search_paths_match_readelf() {
    let ls = Path::new("/bin/ls");
    if !ls.is_file() {
        eprintln!("skip: {} is not a file on this host", ls.display());
        return;
    }
    let found = search_paths(ls).expect("a stock binary's dynamic array is readable");
    eprintln!("/bin/ls search paths: {found:?}");
    agrees_with_readelf(ls, &found);
}

/// The first `node` on `PATH`, then under `$HOME/.nvm/versions/node/*/bin`.
fn find_node() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            let candidate = dir.join("node");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    let home = std::env::var_os("HOME")?;
    let versions = PathBuf::from(home).join(".nvm/versions/node");
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(versions)
        .ok()?
        .filter_map(|entry| entry.ok().map(|entry| entry.path().join("bin/node")))
        .filter(|candidate| candidate.is_file())
        .collect();
    dirs.sort();
    dirs.pop()
}

#[test]
fn a_stock_node_is_accepted_and_its_search_paths_match_readelf() {
    let Some(node) = find_node() else {
        eprintln!("skip: no node binary on PATH or under $HOME/.nvm");
        return;
    };
    let found = search_paths(&node).expect("a stock node's dynamic array is readable");
    eprintln!("{} search paths: {found:?}", node.display());
    agrees_with_readelf(&node, &found);
}
