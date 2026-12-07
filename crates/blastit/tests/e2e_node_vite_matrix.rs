#![allow(clippy::unwrap_used, clippy::expect_used)]
// The Vite matrix drives the `node` view under `blastit dev`; a build without it has nothing to boot.
#![cfg(feature = "node")]
//! Story: `TESTING_PLAN.md` §4 (Local Development): "One command to develop" and "Hot reload".
//! Every Vite major the project supports (6, 7 and 8) runs the four templates (`vanilla`, `react`,
//! `vue`, `svelte`) from source under `blastit dev`, and each major's vanilla app runs the two
//! legs that are about its own build and its own hot path:
//!
//! * `v{N}_{template}_serves_from_source` is the scaffold legs of `e2e_node_vite.rs`, on Vite `N`
//!   (`vite_legs::serves_from_source_checks`). For `react`, `vue` and `svelte` the edit Vite reports
//!   is its `update` (the component's state is kept), never a `full-reload`, and the dependency
//!   optimizer has written `node_modules/.vite/deps` during that boot (its cache is removed first).
//! * `v{N}_vanilla_save_during_load` is `#580`'s leg of `e2e_node_hot_gap.rs` on Vite `N`: a save
//!   made while a client module's request is in flight reaches the page as Vite's `update`.
//! * `v{N}_vanilla_production_build` builds the vanilla app with `npm run build` on each Node, then a
//!   `blastit dev` boot serves the built `dist` as one static view (`docs/frameworks/static-and-spa.md`):
//!   the page, its module script as JavaScript, a path nothing built is `404`, and the project's
//!   `.env` and traversal spellings of it are never served.
//!
//! Every test is `#[ignore]`d so `cargo test --workspace` stays fast; `make vite-matrix` runs them,
//! one at a time (`--test-threads=1`), on the Node the caller names (`BLASTIT_NODE`). Each project is
//! a copy under `CARGO_TARGET_TMPDIR`, installed with `npm ci` from its committed lock, and every boot
//! starts from pristine sources (`restore_vite_major`): the checkout is never written to.
//! `BLASTIT_VITE_CANARY=<version>` installs that Vite over the lock for one run (`prepared_vite_major`).

use std::fs;
use std::path::Path;

/// The Node boots and project copies (shared with the other Node legs).
#[path = "common/node_boot.rs"]
mod node_boot;
/// The loopback ports every boot here takes.
#[path = "common/ports.rs"]
#[allow(dead_code)]
mod ports;
/// The HTTP reader the boot's answers are parsed by.
#[path = "common/views.rs"]
#[allow(dead_code)]
mod views;
/// Vite's HMR socket, as a browser reads it.
#[path = "common/vite_hmr.rs"]
#[allow(dead_code)]
mod vite_hmr;
/// The save-during-load leg's hold and its save loop (shared with `e2e_node_hot_gap.rs`).
#[path = "common/vite_hold.rs"]
#[allow(dead_code)]
mod vite_hold;
/// The Vite legs every scaffold runs (shared with `e2e_node_vite.rs`).
#[path = "common/vite_legs.rs"]
#[allow(dead_code)]
mod vite_legs;
/// The RFC 6455 client the HMR socket is read through.
#[path = "common/ws_wire.rs"]
#[allow(dead_code)]
mod ws_wire;

use node_boot::{
    Boot, BootSpec, node_path, nodes_under_test, npm, prepared_vite_major, remove_tree,
    restore_vite_major,
};
use vite_hmr::{Report, await_served, connected_hmr_socket};
use vite_hold::{
    HELD, REPORT_WITHIN, module_text, release_hold, save_until_updated, start_held_get,
    write_hold_files,
};
use vite_legs::{
    BLASTFILE, REACT, SVELTE, Scaffold, VANILLA, VUE, assert_type,
    keeps_what_is_outside_what_is_served, serves_from_source_checks, write_leg_files,
};

/// The Blastfile of the production leg: one static view over the built folder, with no fallback,
/// so a path nothing was built for is `404` and not the page.
const STATIC_BLASTFILE: &str = "static \"/\" {\n    root \"dist\"\n}\n";

/// One template's scaffold legs on Vite `major`, from source, on each Node under test, one boot at a
/// time. Each boot starts from pristine sources and no optimizer cache, so the dependency check is
/// the optimizer's work on that boot. A dependency template's edit must be Vite's `update` (its state
/// is kept).
fn serves_from_source(major: u8, tpl: &str, scaffold: &Scaffold) {
    let nodes = nodes_under_test();
    let project = prepared_vite_major(major, tpl, "serves-from-source", &nodes[0]);
    let tag = format!("vite{major}-{tpl}-serves");
    let spec = BootSpec {
        tag: &tag,
        env: &[],
        args: &[],
        ready: "/",
    };
    Boot::on_each_node(
        &nodes,
        &project,
        &spec,
        |dir| {
            restore_vite_major(major, tpl, dir);
            write_leg_files(dir, BLASTFILE);
        },
        |boot, node| {
            let line = format!("Vite {major} {tpl} on Node {}", node.version);
            let report = serves_from_source_checks(&boot.project, boot, scaffold, &line);
            if scaffold.deps {
                assert_eq!(
                    report,
                    Report::Update,
                    "{line}: the edit of a dependency template is Vite's update (state kept), not a full reload"
                );
                assert_optimized_deps_written(&boot.project, &line);
            }
        },
    );
}

/// Vite's dependency optimizer wrote its pre-bundled dependencies under `node_modules/.vite/deps`
/// (`#568`) during this boot: the folder exists, and it is not empty.
fn assert_optimized_deps_written(project: &Path, line: &str) {
    let deps = project.join("node_modules/.vite/deps");
    let written = fs::read_dir(&deps)
        .unwrap_or_else(|err| panic!("{line}: {} is missing: {err}", deps.display()))
        .count();
    assert!(written > 0, "{line}: {} is empty", deps.display());
}

/// `#580` on Vite `major`: a save of the held module while its first answer is held reaches the
/// page as Vite's `update`, and a fresh `GET` shows the saved text once the hold is released.
fn save_during_load(major: u8) {
    let nodes = nodes_under_test();
    let project = prepared_vite_major(major, "vanilla", "save-during-load", &nodes[0]);
    let tag = format!("vite{major}-vanilla-save");
    let spec = BootSpec {
        tag: &tag,
        env: &[],
        args: &[],
        ready: "/",
    };
    Boot::on_each_node(
        &nodes,
        &project,
        &spec,
        |dir| {
            restore_vite_major(major, "vanilla", dir);
            write_leg_files(dir, BLASTFILE);
            write_hold_files(dir);
        },
        |boot, node| {
            let line = format!(
                "Vite {major} vanilla save-during-load on Node {}",
                node.version
            );
            let mut socket = connected_hmr_socket(boot, &line);
            let held = start_held_get(boot, HELD, &line);
            save_until_updated(boot, &mut socket, HELD, &module_text("E2E-HELD-1"), &line);
            release_hold(boot);
            let answer = held
                .join()
                .expect("the held request thread")
                .unwrap_or_else(|| {
                    panic!(
                        "{line}: the held GET {HELD} never answered:\n{}",
                        boot.log()
                    )
                });
            assert_eq!(
                answer.status,
                200,
                "{line}: the held GET {HELD}:\n{}",
                boot.log()
            );
            await_served(boot, HELD, "E2E-HELD-1", &line, REPORT_WITHIN);
        },
    );
}

/// The production shape on Vite `major`, built and served on each Node under test: each Node starts
/// from pristine sources, runs `npm run build` itself and removes the last build first, then one
/// `blastit dev` boot serves the built folder as one static view. The page is the built `index.html`,
/// its module script is JavaScript, a path nothing built is `404`, and the project's own files
/// (`.env`, and a traversal spelling of it) are never served.
fn production_build(major: u8) {
    let nodes = nodes_under_test();
    let project = prepared_vite_major(major, "vanilla", "production-build", &nodes[0]);
    let tag = format!("vite{major}-vanilla-build");
    let spec = BootSpec {
        tag: &tag,
        env: &[],
        args: &[],
        ready: "/",
    };
    for node in &nodes {
        restore_vite_major(major, "vanilla", &project);
        remove_tree(&project.join("dist"));
        npm(&project, &node_path(node), &["run", "build"]);
        assert!(
            project.join("dist/index.html").is_file(),
            "Vite {major} on Node {}: npm run build wrote no dist/index.html",
            node.version
        );
        Boot::on_each_node(
            std::slice::from_ref(node),
            &project,
            &spec,
            |dir| write_leg_files(dir, STATIC_BLASTFILE),
            |boot, node| {
                let line = format!("Vite {major} vanilla build on Node {}", node.version);
                let index = boot.get("/");
                assert_eq!(index.status, 200, "{line}: GET /: {}", boot.log());
                assert_type(&index, &["text/html"], "/", &line);
                assert!(
                    index.body.contains("<div id=\"app\">"),
                    "{line}: the built page:\n{}",
                    index.body
                );
                let script = script_path(&index.body);
                let module = boot.get(&script);
                assert_eq!(module.status, 200, "{line}: GET {script}: {}", boot.log());
                assert_type(&module, &["text/javascript"], &script, &line);
                let missing = boot.get("/no/such/path.xyz");
                assert_eq!(missing.status, 404, "{line}: GET /no/such/path.xyz");
                keeps_what_is_outside_what_is_served(boot, &line);
            },
        );
    }
}

/// The module script the built `index.html` loads: the `src` of its `<script>` tag.
fn script_path(index: &str) -> String {
    let tag = index
        .find("<script")
        .expect("the built index loads a script");
    let after = &index[tag..];
    let start = after.find("src=\"").expect("the script tag names a src") + "src=\"".len();
    let end = after[start..].find('"').expect("the src ends with a quote");
    after[start..start + end].to_owned()
}

// --- Vite 6 -----------------------------------------------------------------------------------

#[test]
#[ignore = "Vite matrix: make vite-matrix"]
fn v6_vanilla_serves_from_source() {
    serves_from_source(6, "vanilla", &VANILLA);
}

#[test]
#[ignore = "Vite matrix: make vite-matrix"]
fn v6_react_serves_from_source() {
    serves_from_source(6, "react", &REACT);
}

#[test]
#[ignore = "Vite matrix: make vite-matrix"]
fn v6_vue_serves_from_source() {
    serves_from_source(6, "vue", &VUE);
}

#[test]
#[ignore = "Vite matrix: make vite-matrix"]
fn v6_svelte_serves_from_source() {
    serves_from_source(6, "svelte", &SVELTE);
}

#[test]
#[ignore = "Vite matrix: make vite-matrix"]
fn v6_vanilla_save_during_load() {
    save_during_load(6);
}

#[test]
#[ignore = "Vite matrix: make vite-matrix"]
fn v6_vanilla_production_build() {
    production_build(6);
}

// --- Vite 7 -----------------------------------------------------------------------------------

#[test]
#[ignore = "Vite matrix: make vite-matrix"]
fn v7_vanilla_serves_from_source() {
    serves_from_source(7, "vanilla", &VANILLA);
}

#[test]
#[ignore = "Vite matrix: make vite-matrix"]
fn v7_react_serves_from_source() {
    serves_from_source(7, "react", &REACT);
}

#[test]
#[ignore = "Vite matrix: make vite-matrix"]
fn v7_vue_serves_from_source() {
    serves_from_source(7, "vue", &VUE);
}

#[test]
#[ignore = "Vite matrix: make vite-matrix"]
fn v7_svelte_serves_from_source() {
    serves_from_source(7, "svelte", &SVELTE);
}

#[test]
#[ignore = "Vite matrix: make vite-matrix"]
fn v7_vanilla_save_during_load() {
    save_during_load(7);
}

#[test]
#[ignore = "Vite matrix: make vite-matrix"]
fn v7_vanilla_production_build() {
    production_build(7);
}

// --- Vite 8 (the scaffolds' own locks) ----------------------------------------------------------

#[test]
#[ignore = "Vite matrix: make vite-matrix"]
fn v8_vanilla_serves_from_source() {
    serves_from_source(8, "vanilla", &VANILLA);
}

#[test]
#[ignore = "Vite matrix: make vite-matrix"]
fn v8_react_serves_from_source() {
    serves_from_source(8, "react", &REACT);
}

#[test]
#[ignore = "Vite matrix: make vite-matrix"]
fn v8_vue_serves_from_source() {
    serves_from_source(8, "vue", &VUE);
}

#[test]
#[ignore = "Vite matrix: make vite-matrix"]
fn v8_svelte_serves_from_source() {
    serves_from_source(8, "svelte", &SVELTE);
}

#[test]
#[ignore = "Vite matrix: make vite-matrix"]
fn v8_vanilla_save_during_load() {
    save_during_load(8);
}

#[test]
#[ignore = "Vite matrix: make vite-matrix"]
fn v8_vanilla_production_build() {
    production_build(8);
}
