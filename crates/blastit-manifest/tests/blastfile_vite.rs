//! The `entrypoint vite` spelling, through the real parser and lowering: an
//! optional config file (its folder is Vite's root), an optional production
//! target, the path rules of each, one `entrypoint` per file, refusal of any
//! other shape, and a formatter and `--learn` round trip.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use blastit_manifest::blastfile::{BlastfileEdits, ProposedView, apply_edits};
use blastit_manifest::{Manifest, UidLayout};

const BASE: u32 = UidLayout::DEFAULT_BASE;

#[test]
fn the_three_vite_forms_lower_to_their_paths_and_no_other_executor() {
    for (line, config, target) in [
        ("entrypoint vite", None, None),
        (
            "entrypoint vite \"web/vite.config.ts\"",
            Some("web/vite.config.ts"),
            None,
        ),
        (
            "entrypoint vite \"web/vite.config.ts\" \"build/handler.js\"",
            Some("web/vite.config.ts"),
            Some("build/handler.js"),
        ),
        (
            "entrypoint vite \"web/vite.config.mjs\" \"build/client\"",
            Some("web/vite.config.mjs"),
            Some("build/client"),
        ),
    ] {
        let source = format!("{line}\n\nview page GET \"/*\" {{}}\n");
        let (manifest, _) = Manifest::parse_blastfile(&source, BASE).expect("it parses");
        let vite = manifest.vite().expect("the entry is declared");
        assert_eq!(vite.config.as_deref(), config, "{line}");
        assert_eq!(vite.target.as_deref(), target, "{line}");
        assert!(manifest.php().is_none(), "{line}");
        assert!(manifest.node().is_none(), "{line}");
        assert!(
            manifest.app().is_none(),
            "a Vite file names no callable: {line}"
        );
        assert!(
            manifest.can_boot_without_app(),
            "the entry answers its own views, as `entrypoint node` does: {line}"
        );
    }
}

#[test]
fn the_vite_config_refuses_escapes_absolute_paths_backslashes_and_wrong_endings() {
    for (path, rule) in [
        ("../pasted.ts", "must not contain .."),
        ("web/../pasted.ts", "must not contain .."),
        ("/srv/pasted.ts", "must be a relative path"),
        ("", "must be a relative path"),
        ("web\\\\pasted.ts", "must not contain \\"),
        (
            "pasted.json",
            "must end in .js, .mjs, .cjs, .ts, .mts or .cts",
        ),
        (
            "pasted.php",
            "must end in .js, .mjs, .cjs, .ts, .mts or .cts",
        ),
        (
            "web/.secret/pasted.ts",
            "must not contain a dotfile segment",
        ),
        (".env.ts", "must not contain a dotfile segment"),
    ] {
        let source = format!("entrypoint vite \"{path}\"\n");
        let errors = Manifest::from_blastfile_str(&source).expect_err("the config is refused");
        let rendered = errors.errors()[0].to_string();
        assert!(
            rendered.starts_with("1:1: entrypoint vite: "),
            "{source:?}: {rendered}"
        );
        assert!(rendered.contains(rule), "{source:?}: {rendered}");
        assert!(
            !rendered.contains("pasted"),
            "the path is never echoed: {rendered}"
        );
    }
}

#[test]
fn the_vite_target_refuses_escapes_absolute_paths_and_backslashes() {
    for (target, rule) in [
        ("../pasted", "must not contain .."),
        ("build/../../pasted.js", "must not contain .."),
        ("/srv/pasted.js", "must be a relative path"),
        ("", "must be a relative path"),
        ("build\\\\pasted", "must not contain \\"),
        (".secret/pasted.js", "must not contain a dotfile segment"),
        ("web/.env", "must not contain a dotfile segment"),
    ] {
        let source = format!("entrypoint vite \"web/vite.config.ts\" \"{target}\"\n");
        let errors = Manifest::from_blastfile_str(&source).expect_err("the target is refused");
        let rendered = errors.errors()[0].to_string();
        assert!(
            rendered.starts_with("1:1: entrypoint vite: "),
            "{source:?}: {rendered}"
        );
        assert!(rendered.contains(rule), "{source:?}: {rendered}");
        assert!(
            !rendered.contains("pasted"),
            "the path is never echoed: {rendered}"
        );
    }
}

/// A `'…'` path is the raw spelling, which a vite line does not take: the sentence says the
/// path needs double quotes, rather than naming the end of the line as the problem (`#543`).
#[test]
fn a_vite_path_in_single_quotes_says_it_needs_double_quotes() {
    for source in [
        "entrypoint vite 'web/vite.config.ts'\n",
        "entrypoint vite \"web/vite.config.ts\" 'build/handler.js'\n",
    ] {
        let errors =
            Manifest::from_blastfile_str(source).expect_err("a single-quoted path is refused");
        let rendered = errors.errors()[0].to_string();
        assert!(
            rendered.contains("a \"…\" path, in double quotes"),
            "{source:?}: {rendered}"
        );
        assert!(!rendered.contains("the end of the line"), "{rendered}");
    }
}

#[test]
fn a_vite_line_takes_at_most_a_config_and_a_target_and_no_block() {
    for source in [
        "entrypoint vite \"web/vite.config.ts\" \"build/a.js\" \"build/b.js\"\n",
        "entrypoint vite \"web/vite.config.ts\" {\n    preload \"x\"\n}\n",
        "entrypoint vite {\n}\n",
        "entrypoint vite python\n",
        "entrypoint vite \"web/vite.config.ts\" \"build/a.js\" {\n}\n",
    ] {
        let errors = Manifest::from_blastfile_str(source).expect_err("the line is refused");
        let rendered = errors.errors()[0].to_string();
        assert!(rendered.starts_with("1:"), "{source:?}: {rendered}");
        assert!(
            rendered.contains("the end of the `entrypoint vite` line"),
            "{source:?}: {rendered}"
        );
    }
}

#[test]
fn a_file_declares_one_entrypoint_whatever_its_spelling() {
    for source in [
        "entrypoint vite\nentrypoint vite\n",
        "entrypoint vite \"web/vite.config.ts\"\nentrypoint node \"a.mjs\"\n",
        "entrypoint node \"a.mjs\"\nentrypoint vite \"web/vite.config.ts\"\n",
        "entrypoint python \"app:application\"\nentrypoint vite\n",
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
fn the_formatter_writes_one_canonical_vite_line_and_keeps_its_meaning() {
    for (source, line) in [
        ("entrypoint   vite", "entrypoint vite\n"),
        (
            "entrypoint   vite   \"web/vite.config.ts\"",
            "entrypoint vite \"web/vite.config.ts\"\n",
        ),
        (
            "entrypoint   vite   \"web/vite.config.ts\"   \"build/handler.js\"",
            "entrypoint vite \"web/vite.config.ts\" \"build/handler.js\"\n",
        ),
    ] {
        let source = format!("{source}\n\nview page GET \"/*\" {{}}\n");
        let formatted = blastit_manifest::blastfile::fmt(&source).expect("it formats");
        assert!(formatted.starts_with(line), "{source:?}: {formatted}");
        assert_eq!(
            blastit_manifest::blastfile::fmt(&formatted).expect("it formats again"),
            formatted,
            "formatting is a fixed point"
        );
        let (before, _) = Manifest::parse_blastfile(&source, BASE).expect("the input parses");
        let (after, _) = Manifest::parse_blastfile(&formatted, BASE).expect("the output parses");
        assert_eq!(before, after, "formatting changes no meaning: {source:?}");
    }
}

#[test]
fn a_learn_edit_keeps_the_vite_line() {
    // `--learn` writes through `apply_edits`, whose postcondition rebuilds the
    // model; a Vite entry the rebuild dropped would refuse every such edit.
    for source in [
        "entrypoint vite\n\nview page GET \"/*\" {}\n",
        "entrypoint vite \"web/vite.config.ts\" \"build/handler.js\"\n\nview page GET \"/*\" {}\n",
    ] {
        let edits = BlastfileEdits {
            views: vec![ProposedView {
                name: "orders".to_string(),
                methods: vec!["POST".to_string()],
                patterns: vec!["/orders".to_string()],
            }],
            grants: Vec::new(),
        };
        let edited = apply_edits(source, &edits).expect("the edit keeps the entrypoint");
        let (before, _) = Manifest::parse_blastfile(source, BASE).expect("the input parses");
        let (after, _) = Manifest::parse_blastfile(&edited, BASE).expect("the output parses");
        assert_eq!(before.vite(), after.vite(), "{source:?}");
        let names: Vec<&str> = after.routes().iter().map(|route| route.name()).collect();
        assert_eq!(names, ["page", "orders"]);
    }
}
