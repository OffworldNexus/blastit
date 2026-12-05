//! `ADR-0018` §5 — the `entrypoint node "<file>"` spelling, through the real
//! parser and lowering: one built module, relative to the Blastfile, ending in
//! `.mjs`, `.js` or `.cjs`, never escaping with `..`, one `entrypoint` per file,
//! and a formatter round trip.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use blastit_manifest::blastfile::{BlastfileEdits, ProposedView, apply_edits};
use blastit_manifest::{Manifest, UidLayout};

const BASE: u32 = UidLayout::DEFAULT_BASE;

#[test]
fn the_node_entry_lowers_to_one_built_module_and_no_callable() {
    for entry in [
        "dist/server/handler.mjs",
        "server.js",
        "build/index.cjs",
        "Handler.MJS",
    ] {
        let source = format!("entrypoint node \"{entry}\"\n\nview page GET \"/*\" {{}}\n");
        let (manifest, _) = Manifest::parse_blastfile(&source, BASE).expect("it parses");
        assert_eq!(
            manifest.node().map(|node| node.entry.as_str()),
            Some(entry),
            "{entry}"
        );
        assert!(manifest.php().is_none(), "{entry}");
        assert!(manifest.app().is_none(), "a Node file names no callable");
        assert!(
            manifest.can_boot_without_app(),
            "the entry answers its own views, as `entrypoint php` does"
        );
    }
}

#[test]
fn the_node_entry_rules_refuse_escapes_and_wrong_endings() {
    for (source, rule) in [
        (
            "entrypoint node \"../handler.mjs\"\n",
            "must not contain ..",
        ),
        (
            "entrypoint node \"dist/../../handler.mjs\"\n",
            "must not contain ..",
        ),
        (
            "entrypoint node \"/srv/handler.mjs\"\n",
            "must be a relative path",
        ),
        ("entrypoint node \"\"\n", "must be a relative path"),
        (
            "entrypoint node \"dist\\\\handler.mjs\"\n",
            "must not contain \\",
        ),
        (
            "entrypoint node \"handler.ts\"\n",
            "must end in .mjs, .js or .cjs",
        ),
        (
            "entrypoint node \"handler.php\"\n",
            "must end in .mjs, .js or .cjs",
        ),
    ] {
        let errors = Manifest::from_blastfile_str(source).expect_err("the entry is refused");
        let rendered = errors.errors()[0].to_string();
        assert!(
            rendered.starts_with("1:1: entrypoint node: "),
            "{source:?}: {rendered}"
        );
        assert!(rendered.contains(rule), "{source:?}: {rendered}");
        assert!(
            !rendered.contains("handler"),
            "the path is never echoed: {rendered}"
        );
    }
}

#[test]
fn a_file_declares_one_entrypoint_whatever_its_spelling() {
    for source in [
        "entrypoint node \"a.mjs\"\nentrypoint node \"b.mjs\"\n",
        "entrypoint node \"a.mjs\"\nentrypoint php \"index.php\"\n",
        "entrypoint python \"app:application\"\nentrypoint node \"a.mjs\"\n",
    ] {
        let errors = Manifest::from_blastfile_str(source).expect_err("the second is refused");
        let rendered = errors.errors()[0].to_string();
        assert!(
            rendered.contains("a file declares one `entrypoint`"),
            "{source:?}: {rendered}"
        );
    }
}

#[test]
fn the_node_entry_takes_no_block() {
    assert!(
        Manifest::from_blastfile_str("entrypoint node \"a.mjs\" {\n    preload \"x\"\n}\n")
            .is_err(),
        "only `entrypoint python` takes a block"
    );
}

#[test]
fn the_formatter_keeps_one_canonical_entrypoint_node_line() {
    let source = "entrypoint node   \"dist/server/handler.mjs\"\n\nview page GET \"/*\" {}\n";
    let formatted = blastit_manifest::blastfile::fmt(source).expect("it formats");
    assert!(
        formatted.contains("entrypoint node \"dist/server/handler.mjs\"\n"),
        "{formatted}"
    );
    assert_eq!(
        blastit_manifest::blastfile::fmt(&formatted).expect("it formats again"),
        formatted,
        "formatting is a fixed point"
    );
    let (before, _) = Manifest::parse_blastfile(source, BASE).expect("the input parses");
    let (after, _) = Manifest::parse_blastfile(&formatted, BASE).expect("the output parses");
    assert!(before.equivalent(&after), "formatting changes no meaning");
}

#[test]
fn a_learn_edit_keeps_the_entrypoint_node_line() {
    // `--learn` writes through `apply_edits`, whose postcondition rebuilds the
    // model; a Node entry that the rebuild dropped would refuse every such edit.
    let source = "entrypoint node \"dist/server/handler.mjs\"\n\nview page GET \"/*\" {}\n";
    let edits = BlastfileEdits {
        views: vec![ProposedView {
            name: "orders".to_string(),
            methods: vec!["POST".to_string()],
            patterns: vec!["/orders".to_string()],
        }],
        grants: Vec::new(),
    };
    let edited = apply_edits(source, &edits).expect("the edit keeps the entrypoint");
    let (manifest, _) = Manifest::parse_blastfile(&edited, BASE).expect("it parses");
    assert_eq!(
        manifest.node().map(|node| node.entry.as_str()),
        Some("dist/server/handler.mjs")
    );
    let names: Vec<&str> = manifest.routes().iter().map(|route| route.name()).collect();
    assert_eq!(names, ["page", "orders"]);
}
