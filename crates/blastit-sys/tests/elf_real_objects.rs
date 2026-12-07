//! The walks read the objects a real system ships, not only the bytes this crate
//! builds: the system `ls` and a stock `node`.
//!
//! A real object carries a `PT_DYNAMIC` and the tables the loader maps, so both the
//! search paths and the dynamic symbols must parse, pass the placement checks and read
//! without a panic. Where `readelf` is installed, the results are compared with what
//! `readelf` prints for the same object: `readelf -d` for the search paths and
//! `readelf --dyn-syms` for the symbols, an independent reading of the same tables
//! (it does use section headers, which is why it is the check and not the source).
//! `node` is looked up on `PATH` and then under `$HOME/.nvm`. It is a real object like
//! the system ones, so a host with no node fails and names the install (`nvm install 22`),
//! never a skip.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Command;

use blastit_sys::elf::{Elf, MAX_TABLE_BYTES};

/// `DT_RPATH` and `DT_RUNPATH`: the search-path tags the provenance scan reads.
const SEARCH_PATH_TAGS: [u64; 2] = [15, 29];

/// The bound the provenance scan passes for a dynamic array.
const LIMIT: u64 = 1024 * 1024;

/// The symbols that the PHP and Python gates require to be defined, by name.
const REQUIRED: [&str; 3] = ["Py_InitializeEx", "PyGILState_Ensure", "PyOS_BeforeFork"];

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

/// Reads `path`'s dynamic symbols through the loader's walk: every name in table order
/// and how many are defined.
fn loader_symbols(path: &Path) -> Result<(Vec<String>, usize), String> {
    let file = File::open(path).expect("an object that exists can be opened");
    let mut elf = Elf::parse(file).map_err(|err| format!("parse: {err}"))?;
    let symbols = elf
        .dynsym_names(MAX_TABLE_BYTES)
        .map_err(|err| format!("dynsym: {err}"))?;
    let defined = symbols.iter().filter(|symbol| symbol.defined).count();
    Ok((
        symbols.into_iter().map(|symbol| symbol.name).collect(),
        defined,
    ))
}

/// The names `readelf --dyn-syms` prints for `path`, in table order, versions stripped,
/// or `None` when `readelf` is not installed.
fn readelf_dynsym_names(path: &Path) -> Option<Vec<String>> {
    let output = Command::new("readelf")
        .arg("--dyn-syms")
        .arg("-W")
        .arg(path)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let names = text
        .lines()
        .filter(|line| {
            line.trim_start().split(':').next().is_some_and(|num| {
                !num.is_empty() && num.trim().bytes().all(|byte| byte.is_ascii_digit())
            })
        })
        .map(|line| {
            // `Num: Value Size Type Bind Vis Ndx Name [(version)]`; the null symbol has no
            // name column.
            let fields: Vec<&str> = line.split_whitespace().collect();
            fields
                .get(7)
                .and_then(|name| name.split('@').next())
                .unwrap_or("")
                .to_owned()
        })
        .collect();
    Some(names)
}

/// Checks the walk's result against `readelf -d`. A host without `readelf` fails here:
/// the comparison is the test, so it is never skipped.
fn agrees_with_readelf(path: &Path, found: &[String]) {
    match readelf_search_paths(path) {
        Some(expected) => assert_eq!(
            found,
            expected.as_slice(),
            "the walk and readelf -d disagree on {}",
            path.display()
        ),
        None => panic!(
            "readelf could not read {}: install it with `apt install binutils`",
            path.display()
        ),
    }
}

/// Checks the loader's symbol names against `readelf --dyn-syms`. A host without
/// `readelf` fails here: the comparison is the test, so it is never skipped.
fn symbols_agree_with_readelf(path: &Path, found: &[String]) {
    match readelf_dynsym_names(path) {
        Some(expected) => assert_eq!(
            found,
            expected.as_slice(),
            "the loader's symbols and readelf --dyn-syms disagree on {}",
            path.display()
        ),
        None => panic!(
            "readelf could not read {}: install it with `apt install binutils`",
            path.display()
        ),
    }
}

#[test]
fn the_system_ls_parses_and_its_search_paths_match_readelf() {
    let ls = Path::new("/bin/ls");
    assert!(
        ls.is_file(),
        "{} is missing: install coreutils (`apt install coreutils`)",
        ls.display()
    );
    let found = search_paths(ls).expect("a stock binary's dynamic array is readable");
    eprintln!("/bin/ls search paths: {found:?}");
    agrees_with_readelf(ls, &found);
}

#[test]
fn the_system_ls_yields_its_dynamic_symbols_and_exports_no_required_name() {
    let ls = Path::new("/bin/ls");
    assert!(
        ls.is_file(),
        "{} is missing: install coreutils (`apt install coreutils`)",
        ls.display()
    );
    let (names, _defined) = loader_symbols(ls).expect("a stock binary's dynamic table is readable");
    eprintln!("/bin/ls has {} dynamic symbols", names.len());
    for name in REQUIRED {
        assert!(
            !names.iter().any(|found| found == name),
            "ls exports {name}"
        );
    }
    symbols_agree_with_readelf(ls, &names);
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

/// The node the two node cases read. A missing node is a failure that names the
/// install, never a skip: node is a real object the walk must read, like `/bin/ls`.
fn require_node() -> PathBuf {
    find_node().unwrap_or_else(|| {
        panic!(
            "no node binary on PATH or under $HOME/.nvm: install node 22 or newer \
             (e.g. `nvm install 22`) so this test can read a real node object"
        )
    })
}

#[test]
fn a_stock_node_is_accepted_and_its_search_paths_match_readelf() {
    let node = require_node();
    let found = search_paths(&node).expect("a stock node's dynamic array is readable");
    eprintln!("{} search paths: {found:?}", node.display());
    agrees_with_readelf(&node, &found);
}

#[test]
fn a_stock_node_yields_its_dynamic_symbols_and_they_match_readelf() {
    let node = require_node();
    let (names, defined) = loader_symbols(&node).expect("a stock node's dynamic table is readable");
    eprintln!(
        "{} has {} dynamic symbols, {defined} defined",
        node.display(),
        names.len()
    );
    assert!(defined > 0, "a stock node exports its own symbols");
    symbols_agree_with_readelf(&node, &names);
}
