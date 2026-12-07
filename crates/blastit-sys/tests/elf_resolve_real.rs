//! `Elf::resolve` against the objects a host ships, name by name, with `readelf` as the
//! independent reading.
//!
//! For every defined `FUNC` or `OBJECT` symbol `readelf --dyn-syms` lists with a nonzero
//! value, binding `GLOBAL`, `WEAK` or `UNIQUE`, default visibility and the default
//! version, `resolve` must return a definition at that value. A name `readelf` lists more
//! than once (versions of one symbol) must resolve to one of its values.
//!
//! A missing object or a missing `readelf` is a failure that names the package to install,
//! never a skip. `node` is the same: a host with no node on `PATH` or under `$HOME/.nvm`
//! fails and names the install (`nvm install 22`).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Command;

use blastit_sys::elf::{Elf, MAX_TABLE_BYTES};

/// The defined symbols `readelf --dyn-syms` lists for `path`: each name (its version
/// stripped) and its value, for the symbols the loader's unversioned lookup can return.
fn readelf_defined(path: &Path) -> Vec<(String, u64)> {
    let output = Command::new("readelf")
        .arg("--dyn-syms")
        .arg("-W")
        .arg(path)
        .output()
        .unwrap_or_else(|err| {
            panic!("readelf could not run ({err}): install it with `apt install binutils`")
        });
    assert!(
        output.status.success(),
        "readelf --dyn-syms failed on {}: {}",
        path.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8_lossy(&output.stdout);
    let mut defined = Vec::new();
    for line in text.lines() {
        // `Num: Value Size Type Bind Vis Ndx Name`; the null symbol has no name.
        let fields: Vec<&str> = line.split_whitespace().collect();
        let [num, value, _size, kind, bind, vis, ndx, name, ..] = fields.as_slice() else {
            continue;
        };
        if !num.ends_with(':')
            || !matches!(*kind, "FUNC" | "OBJECT")
            || !matches!(*bind, "GLOBAL" | "WEAK" | "UNIQUE")
            || *vis != "DEFAULT"
            || *ndx == "UND"
        {
            continue;
        }
        // `name@VER` is a non-default version, which an unversioned lookup never returns;
        // `name@@VER` is the default one, and a bare name is unversioned.
        if name.contains('@') && !name.contains("@@") {
            continue;
        }
        let Ok(value) = u64::from_str_radix(value, 16) else {
            continue;
        };
        if value == 0 {
            continue;
        }
        let base = name.split('@').next().unwrap_or(*name);
        defined.push((base.to_owned(), value));
    }
    defined
}

/// `path` must exist: a missing object is a failure that names the package that ships it.
fn required_object(path: &str, package: &str) -> PathBuf {
    let path = PathBuf::from(path);
    assert!(
        path.is_file(),
        "{} is missing: this test reads that real object; install it with `apt install {package}`",
        path.display()
    );
    path
}

/// Every defined symbol of `path` resolves to a definition at the value `readelf` gives,
/// and `path` lists at least `min_defined` of them so the check is not vacuous.
fn resolve_agrees_with_readelf(path: &Path, min_defined: usize) {
    let defined = readelf_defined(path);
    assert!(
        defined.len() >= min_defined,
        "readelf lists {} defined function or data symbols in {}, expected at least {min_defined}",
        defined.len(),
        path.display()
    );
    let mut values: BTreeMap<String, BTreeSet<u64>> = BTreeMap::new();
    for (name, value) in &defined {
        values.entry(name.clone()).or_default().insert(*value);
    }
    let file = File::open(path).expect("the object opens");
    let mut elf =
        Elf::parse(file).unwrap_or_else(|err| panic!("{} is not readable: {err}", path.display()));
    for (name, value) in &defined {
        let resolved = elf
            .resolve(name, MAX_TABLE_BYTES)
            .unwrap_or_else(|err| panic!("resolve(`{name}`) failed on {}: {err}", path.display()))
            .unwrap_or_else(|| {
                panic!(
                    "{}: readelf lists `{name}` defined at {value:#x}, but resolve finds no definition",
                    path.display()
                )
            });
        let listed = &values[name.as_str()];
        assert!(
            listed.contains(&resolved.value),
            "{}: resolve(`{name}`) is at {:#x}, but readelf lists it at {listed:x?}",
            path.display(),
            resolved.value
        );
    }
}

/// The first `node` on `PATH`, then the newest under `$HOME/.nvm/versions/node`.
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
    let mut candidates: Vec<PathBuf> = std::fs::read_dir(versions)
        .ok()?
        .filter_map(|entry| entry.ok().map(|entry| entry.path().join("bin/node")))
        .filter(|candidate| candidate.is_file())
        .collect();
    candidates.sort();
    candidates.pop()
}

#[test]
fn the_system_ls_resolves_every_defined_symbol_to_the_value_readelf_gives() {
    let ls = required_object("/bin/ls", "coreutils");
    resolve_agrees_with_readelf(&ls, 0);
}

#[test]
fn the_host_libphp_resolves_every_defined_symbol_to_the_value_readelf_gives() {
    let libphp = required_object("/usr/lib/libphp8.4.so", "libphp8.4-embed");
    resolve_agrees_with_readelf(&libphp, 100);
}

#[test]
fn the_host_libpython_resolves_every_defined_symbol_to_the_value_readelf_gives() {
    let libpython = required_object(
        "/usr/lib/x86_64-linux-gnu/libpython3.13.so.1.0",
        "libpython3.13",
    );
    resolve_agrees_with_readelf(&libpython, 100);
}

#[test]
fn a_stock_node_resolves_every_defined_symbol_to_the_value_readelf_gives() {
    let node = find_node().unwrap_or_else(|| {
        panic!(
            "no node binary on PATH or under $HOME/.nvm: install node 22 or newer \
             (e.g. `nvm install 22`) so this test can read a real node object"
        )
    });
    resolve_agrees_with_readelf(&node, 100);
}
