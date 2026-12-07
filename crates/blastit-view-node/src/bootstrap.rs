//! The view bootstrap, composed into one module and sealed in memory (ADR-0018 point 4,
//! #507).
//!
//! The bootstrap is five editable modules: `view.mjs` imports `upgrade.mjs`,
//! `accounting.mjs`, `pages.mjs` and `entryless.mjs` beside itself. Node resolves such an import by name, from the
//! directory the importing module was loaded from, so any directory the view's uid can
//! write is a directory whose modules it can swap after the boot's check. This module
//! joins the four into one ES module ([`compose`]) and seals its text in a `memfd`
//! ([`seal`]). `node` runs it from `/proc/self/fd/<n>`: the inode is fixed by the seals,
//! and no name or directory is involved, so there is nothing to swap.

use std::io;
use std::os::fd::OwnedFd;

use blastit_sys::sealed_memfd;

/// The view module, the bootstrap's entry: the editable source.
pub const VIEW_SOURCE: &str = include_str!("../bootstrap/view.mjs");

/// The websocket facade (ADR-0018 point 8).
pub const UPGRADE_SOURCE: &str = include_str!("../bootstrap/upgrade.mjs");

/// Per-flow CPU accounting (ADR-0018 point 7, #220).
pub const ACCOUNTING_SOURCE: &str = include_str!("../bootstrap/accounting.mjs");

/// The answers of a Vite view whose entry file does not exist yet (ADR-0018 point 6).
pub const PAGES_SOURCE: &str = include_str!("../bootstrap/pages.mjs");

/// The no-entry answers and the dev failure sentences of a Vite view (ADR-0018 point 6).
pub const ENTRYLESS_SOURCE: &str = include_str!("../bootstrap/entryless.mjs");

/// The sibling modules the view imports beside itself, in composition order (a module
/// that imports another comes after it): the specifier it names each by, its source,
/// and the one name it exports and the view uses.
const SIBLINGS: [(&str, &str, &str); 4] = [
    ("./upgrade.mjs", UPGRADE_SOURCE, "Upgrades"),
    ("./accounting.mjs", ACCOUNTING_SOURCE, "Accounting"),
    ("./pages.mjs", PAGES_SOURCE, "Pages"),
    ("./entryless.mjs", ENTRYLESS_SOURCE, "Entryless"),
];

/// The name the sealed memory file is labelled with (`/proc/self/fd` shows it).
const MEMFD_NAME: &str = "blastit-view-bootstrap";

/// Composes the bootstrap as one ES module.
///
/// Each sibling becomes a `const` bound to an immediately invoked function that holds
/// its whole source and returns the name the view uses, so the siblings' top-level
/// names (`CHUNK`, `INITIAL_WINDOW`) cannot collide with the view's. Their `export`s
/// are dropped, and their `node:` imports are hoisted above everything, since an
/// `import` is only legal at the top of a module. A sibling import the view names is
/// dropped, the sibling being in scope already.
///
/// # Errors
///
/// A message naming the source and the import line when a source holds an import
/// this composition cannot resolve (anything but `node:` and the siblings).
pub fn compose() -> Result<String, String> {
    let mut hoisted: Vec<&str> = Vec::new();
    let mut scopes = String::new();
    for (specifier, source, export) in SIBLINGS {
        let body = strip(specifier, source, &mut hoisted)?;
        scopes.push_str(&format!(
            "const {{ {export} }} = (() => {{\n{body}return {{ {export} }};\n}})();\n"
        ));
    }
    let view = strip("view.mjs", VIEW_SOURCE, &mut hoisted)?;
    let mut out = String::with_capacity(VIEW_SOURCE.len() + scopes.len() + 1024);
    for line in hoisted {
        out.push_str(line);
        out.push('\n');
    }
    out.push_str(&scopes);
    out.push_str(&view);
    Ok(out)
}

/// `source` without its sibling imports and its `export` keywords, its `node:` import
/// lines collected into `hoisted` (each once).
fn strip<'a>(origin: &str, source: &'a str, hoisted: &mut Vec<&'a str>) -> Result<String, String> {
    let mut body = String::with_capacity(source.len());
    for line in source.lines() {
        if line.starts_with("import ") {
            if SIBLINGS
                .iter()
                .any(|(specifier, _, _)| line.ends_with(&format!("from '{specifier}';")))
            {
                continue;
            }
            if line.contains("from 'node:") && line.ends_with(';') {
                if !hoisted.contains(&line) {
                    hoisted.push(line);
                }
                continue;
            }
            return Err(format!(
                "{origin}: the bootstrap cannot resolve the import {line:?}"
            ));
        }
        body.push_str(line.strip_prefix("export ").unwrap_or(line));
        body.push('\n');
    }
    Ok(body)
}

/// Seals `source` in a new `memfd`: written once, then `F_SEAL_WRITE`, `GROW`, `SHRINK`
/// and `SEAL`, so the descriptor holds exactly these bytes for as long as it is open.
/// The descriptor is close-on-exec; the fork clears that for the exec that carries it.
///
/// # Errors
///
/// The `memfd_create`, write or seal failure, as the kernel reported it.
pub fn seal(source: &str) -> io::Result<OwnedFd> {
    sealed_memfd(MEMFD_NAME, source.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::compose;

    #[test]
    fn the_composed_bootstrap_has_no_sibling_import_and_no_export() {
        let composed = match compose() {
            Ok(composed) => composed,
            Err(reason) => panic!("the shipped bootstrap does not compose: {reason}"),
        };
        assert!(!composed.contains("from './"), "a sibling import is left");
        assert!(!composed.lines().any(|line| line.starts_with("export ")));
        assert!(composed.contains("const { Upgrades } = (() => {"));
        assert!(composed.contains("const { Accounting } = (() => {"));
        assert!(composed.contains("const { Pages } = (() => {"));
        assert!(composed.contains("const { Entryless } = (() => {"));
    }
}
