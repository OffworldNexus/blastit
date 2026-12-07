#![allow(clippy::unwrap_used, clippy::expect_used)]
//! `#543` slice 3a: `entrypoint vite` in production and in `blastit check`, through the real
//! `blastit` binary.
//!
//! Production finds the build by convention from `package.json` and the lockfile beside the
//! Blastfile, refuses a build that is missing or older than its sources, and never runs the
//! project's JavaScript or Vite. Each case is one fixture project under `CARGO_TARGET_TMPDIR`
//! and one run: `blastit check` (refusals exit `2`), or a production boot. An unprivileged
//! production boot is refused before it reads the Blastfile or binds a port, so the lab sees
//! that refusal and nothing more; serving as root is `make e2e-root` (slice 3b).
//!
//! The programs on `PATH` are stubs. Each answers `--version` and records any other run as a
//! file in `sentinels/`, so "no project code ran" is a fact on disk rather than a guess.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, SystemTime};

use blastit_testkit::scratch::Scratch;

const BINARY: &str = env!("CARGO_BIN_EXE_blastit");

/// The programs a build or a boot could run: Node, and each package manager a build names.
const TOOLS: [&str; 5] = ["node", "npm", "pnpm", "yarn", "bun"];

/// The Blastfile most cases name: `entrypoint vite` with no path and one catch-all view.
const VITE: &str = "entrypoint vite\n\nview site \"/*\" {\n}\n";

/// A Vite project with no server framework: the convention is a folder named `dist`.
const VITE_PACKAGE: &str =
    r#"{"devDependencies":{"vite":"6.0.0"},"scripts":{"build":"vite build"}}"#;

/// The words a gate refusal uses. A check that passed the gate says none of them.
const GATE_REFUSALS: [&str; 7] = [
    "entrypoint vite:",
    "entrypoint node",
    "is missing",
    "is older than",
    "no node found",
    "Node view shim",
    "cannot tell where",
];

/// One fixture project: the Blastfile, `bin/` (the stubs, the only `PATH`) and `sentinels/`.
struct Fixture {
    dir: PathBuf,
    _scratch: Scratch,
}

impl Fixture {
    fn new(name: &str, blastfile: &str) -> Self {
        let scratch = Scratch::private(
            Path::new(env!("CARGO_TARGET_TMPDIR")),
            "e2e-vite-production",
            name,
        );
        let dir = scratch.path().to_path_buf();
        blastit_testkit::fs::create_private_dirs(&dir.join("bin")).expect("create bin");
        blastit_testkit::fs::create_private_dirs(&dir.join("sentinels")).expect("create sentinels");
        let fixture = Self {
            dir,
            _scratch: scratch,
        };
        fixture.write("Blastfile", blastfile);
        for tool in TOOLS {
            fixture.stub(tool);
        }
        fixture
    }

    /// Writes `rel`, creating its folders, with its modification time `age` seconds back.
    fn aged(&self, rel: &str, body: &str, age: u64) {
        let path = self.dir.join(rel);
        blastit_testkit::fs::create_dirs(path.parent().expect("a parent folder"))
            .expect("create the folder");
        fs::write(&path, body).expect("write the file");
        let time = SystemTime::now() - Duration::from_secs(age);
        fs::File::options()
            .write(true)
            .open(&path)
            .expect("open the file")
            .set_modified(time)
            .expect("set the modification time");
    }

    /// Writes `rel` as the build that was just made: its modification time is now.
    fn write(&self, rel: &str, body: &str) {
        self.aged(rel, body, 0);
    }

    /// A program on `PATH` that answers `--version` as Node 22 and records any other run.
    /// The record is a shell redirection, so it needs no program beyond the shell itself.
    fn stub(&self, tool: &str) {
        let sentinel = self.dir.join("sentinels").join(format!("{tool}-ran"));
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo v22.1.0; exit 0; fi\n: > '{}'\n",
            sentinel.display()
        );
        let path = self.dir.join("bin").join(tool);
        fs::write(&path, script).expect("write the stub");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod the stub");
    }

    /// The names of the runs the stubs recorded, sorted; empty when no project code ran.
    fn sentinels(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.dir.join("sentinels"))
            .expect("read sentinels")
            .map(|entry| {
                entry
                    .expect("read an entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }

    /// A Vite project whose sources are two minutes old, with the given `package.json` and
    /// lockfile. Nothing is built yet.
    fn project(&self, package: &str, lock: Option<&str>) {
        self.aged("package.json", package, 300);
        if let Some(lock) = lock {
            self.aged(lock, "lock\n", 300);
        }
        self.aged("src/main.ts", "export {};\n", 120);
    }
}

/// `blastit check` in the fixture, with `PATH` the stubs only.
fn check(fixture: &Fixture) -> Output {
    Command::new(BINARY)
        .arg("check")
        .env_clear()
        .env("PATH", fixture.dir.join("bin"))
        .current_dir(&fixture.dir)
        .stdin(Stdio::null())
        .output()
        .expect("run blastit check")
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// Asserts `line` is one whole line of stderr, so a doubled head fails.
fn assert_line(output: &Output, line: &str) {
    let text = stderr(output);
    assert!(
        text.lines().any(|candidate| candidate == line),
        "expected the line {line:?} on stderr; exit {:?}:\n{text}",
        output.status.code()
    );
}

/// Asserts the check was refused with exit `2` and `line` on stderr.
fn assert_refused(output: &Output, line: &str) {
    assert_eq!(output.status.code(), Some(2), "{}", stderr(output));
    assert_line(output, line);
}

/// Asserts the check got past every gate: none of the gates' sentences on either stream.
fn assert_gates_passed(output: &Output) {
    let text = format!(
        "{}{}",
        stderr(output),
        String::from_utf8_lossy(&output.stdout)
    );
    for needle in GATE_REFUSALS {
        assert!(
            !text.contains(needle),
            "a gate refused a file it should accept ({needle:?}; exit {:?}):\n{text}",
            output.status.code()
        );
    }
}

// --- refusals: a build that is not there, or cannot be named -------------------------------

#[test]
fn a_missing_convention_build_names_the_file_and_the_npm_command() {
    let fixture = Fixture::new("missing-npm", VITE);
    fixture.project(VITE_PACKAGE, Some("package-lock.json"));
    let output = check(&fixture);
    assert_refused(
        &output,
        "blastit check: dist/index.html is missing; run npm run build first; if your build writes \
         elsewhere, name its folder: entrypoint vite \"vite.config.ts\" \"<folder>\"",
    );
    assert!(fixture.sentinels().is_empty(), "{:?}", fixture.sentinels());
}

#[test]
fn pnpm_and_yarn_lockfiles_each_name_their_own_build_command() {
    for (name, lock, command) in [
        ("pnpm", "pnpm-lock.yaml", "pnpm run build"),
        ("yarn", "yarn.lock", "yarn build"),
    ] {
        let fixture = Fixture::new(name, VITE);
        fixture.project(VITE_PACKAGE, Some(lock));
        let output = check(&fixture);
        assert_refused(
            &output,
            &format!(
                "blastit check: dist/index.html is missing; run {command} first; if your build \
                 writes elsewhere, name its folder: entrypoint vite \"vite.config.ts\" \"<folder>\""
            ),
        );
    }
}

#[test]
fn a_project_without_a_lockfile_names_the_lockfile_it_needs() {
    let fixture = Fixture::new("no-lock", VITE);
    fixture.project(VITE_PACKAGE, None);
    let output = check(&fixture);
    assert_refused(
        &output,
        "blastit check: dist/index.html is missing; add the lockfile your package manager writes \
         (pnpm-lock.yaml, yarn.lock, bun.lock or package-lock.json) beside the Blastfile, so \
         blastit can name the build; if your build writes elsewhere, name its folder: entrypoint \
         vite \"vite.config.ts\" \"<folder>\"",
    );
}

#[test]
fn a_package_without_a_build_script_names_scripts_build() {
    let fixture = Fixture::new("no-script", VITE);
    fixture.project(
        r#"{"devDependencies":{"vite":"6.0.0"}}"#,
        Some("package-lock.json"),
    );
    let output = check(&fixture);
    assert_refused(
        &output,
        "blastit check: dist/index.html is missing; package.json has no scripts.build: add the \
         script that writes the entry; if your build writes elsewhere, name its folder: entrypoint \
         vite \"vite.config.ts\" \"<folder>\"",
    );
}

#[test]
fn a_build_older_than_its_sources_names_the_newer_source() {
    let fixture = Fixture::new("stale", VITE);
    fixture.project(VITE_PACKAGE, Some("package-lock.json"));
    fixture.aged("dist/index.html", "<!doctype html>\n", 120);
    fixture.aged("src/main.ts", "export const changed = 1;\n", 0);
    let output = check(&fixture);
    assert_refused(
        &output,
        "blastit check: dist/index.html is older than src/main.ts; run npm run build first",
    );
}

#[test]
fn an_unknown_framework_refuses_with_the_exact_override_line() {
    let fixture = Fixture::new("express", VITE);
    fixture.project(
        r#"{"dependencies":{"express":"5.0.0"},"devDependencies":{"vite":"6.0.0"}}"#,
        Some("package-lock.json"),
    );
    fixture.write("vite.config.js", "export default {};\n");
    let output = check(&fixture);
    assert_refused(
        &output,
        "blastit check: entrypoint vite: cannot tell where express builds its server; name it: \
         entrypoint vite \"vite.config.js\" \"build/server/handler.mjs\"",
    );
}

#[test]
fn the_config_named_in_the_blastfile_is_named_as_written() {
    let fixture = Fixture::new(
        "written-config",
        "entrypoint vite \"web/vite.config.mjs\"\n\nview site \"/*\" {\n}\n",
    );
    fixture.project(
        r#"{"dependencies":{"react-router":"7.0.0"},"devDependencies":{"vite":"6.0.0"}}"#,
        Some("pnpm-lock.yaml"),
    );
    let output = check(&fixture);
    assert_refused(
        &output,
        "blastit check: entrypoint vite: cannot tell where react-router builds its server; name \
         it: entrypoint vite \"web/vite.config.mjs\" \"build/server/handler.mjs\"",
    );
}

#[test]
fn a_project_without_a_package_json_names_this_project() {
    let fixture = Fixture::new("no-package", VITE);
    let output = check(&fixture);
    assert_refused(
        &output,
        "blastit check: entrypoint vite: cannot tell where this project builds its server; name \
         it: entrypoint vite \"vite.config.ts\" \"build/server/handler.mjs\"",
    );
}

#[test]
fn a_folder_that_would_publish_the_project_is_refused_before_it_is_read() {
    for (name, root, expected) in [
        (
            "publish-dot",
            ".",
            "blastit check: entrypoint vite: \".\" would publish the Blastfile's own folder, with its \
             sources and package.json; name the folder your build writes, such as \"dist\"",
        ),
        (
            "publish-modules",
            "node_modules",
            "blastit check: entrypoint vite: \"node_modules\" would publish node_modules, with every \
             installed package; name the folder your build writes, such as \"dist\"",
        ),
        // The parser refuses a dotfile segment first, so the folder is never considered.
        (
            "publish-dotfile",
            ".secrets",
            "blastit check: manifest ./Blastfile: 1:1: entrypoint vite: must not contain a dotfile segment",
        ),
    ] {
        let fixture = Fixture::new(
            name,
            &format!("entrypoint vite \"vite.config.ts\" \"{root}\"\n\nview site \"/*\" {{\n}}\n"),
        );
        fixture.project(VITE_PACKAGE, Some("package-lock.json"));
        let output = check(&fixture);
        assert_refused(&output, expected);
    }
}

#[test]
fn a_folder_link_out_of_the_project_is_refused() {
    let fixture = Fixture::new(
        "link-out",
        "entrypoint vite \"vite.config.ts\" \"web\"\n\nview site \"/*\" {\n}\n",
    );
    fixture.project(VITE_PACKAGE, Some("package-lock.json"));
    let outside = Fixture::new("link-target", VITE);
    outside.write("index.html", "<!doctype html>\n");
    std::os::unix::fs::symlink(&outside.dir, fixture.dir.join("web"))
        .expect("link a folder out of the project");
    let output = check(&fixture);
    assert_refused(
        &output,
        "blastit check: entrypoint vite: web links outside the Blastfile's folder; the built output \
         must be inside it",
    );
}

#[test]
fn a_build_older_than_index_html_is_refused() {
    let fixture = Fixture::new("stale-index", VITE);
    fixture.project(VITE_PACKAGE, Some("package-lock.json"));
    fixture.aged("dist/index.html", "<!doctype html>\n", 120);
    fixture.write("index.html", "<!doctype html>\n<title>new</title>\n");
    let output = check(&fixture);
    assert_refused(
        &output,
        "blastit check: dist/index.html is older than index.html; run npm run build first",
    );
}

#[test]
fn a_view_the_folder_does_not_serve_is_warned_on_check() {
    let fixture = Fixture::new("dropped-view", VITE);
    fixture.project(VITE_PACKAGE, Some("package-lock.json"));
    fixture.write("dist/index.html", "<!doctype html>\n");
    let output = check(&fixture);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert_line(
        &output,
        "blastit check: warning: view \"site\" is not served: entrypoint vite serves the built \
         folder \"dist\" at /",
    );
}

#[test]
fn a_package_json_that_lists_no_vite_says_so() {
    let fixture = Fixture::new("no-vite", VITE);
    fixture.project(
        r#"{"devDependencies":{"typescript":"5.0.0"}}"#,
        Some("package-lock.json"),
    );
    let output = check(&fixture);
    assert_refused(
        &output,
        "blastit check: entrypoint vite: package.json lists no vite, so blastit has no Vite build to \
         serve; name the output: entrypoint vite \"vite.config.ts\" \"build/server/handler.mjs\"",
    );
}

#[test]
fn a_nitro_project_is_refused_as_a_server_framework() {
    let fixture = Fixture::new("nitro", VITE);
    fixture.project(
        r#"{"dependencies":{"nitropack":"2.0.0"},"devDependencies":{"vite":"6.0.0"}}"#,
        Some("package-lock.json"),
    );
    let output = check(&fixture);
    assert_refused(
        &output,
        "blastit check: entrypoint vite: cannot tell where nitropack builds its server; name it: \
         entrypoint vite \"vite.config.ts\" \"build/server/handler.mjs\"",
    );
}

#[test]
fn the_config_named_is_the_one_vite_loads_first() {
    // Vite's lookup order is js, mjs, ts, cjs, mts, cts: `vite.config.ts` beats `vite.config.cjs`.
    let fixture = Fixture::new("config-order", VITE);
    fixture.project(
        r#"{"dependencies":{"react-router":"7.0.0"},"devDependencies":{"vite":"6.0.0"}}"#,
        Some("package-lock.json"),
    );
    fixture.write("vite.config.cjs", "module.exports = {};\n");
    fixture.write("vite.config.ts", "export default {};\n");
    let output = check(&fixture);
    assert_refused(
        &output,
        "blastit check: entrypoint vite: cannot tell where react-router builds its server; name it: \
         entrypoint vite \"vite.config.ts\" \"build/server/handler.mjs\"",
    );
}

#[test]
fn an_oversize_package_json_is_refused_by_name() {
    let fixture = Fixture::new("oversize-package", VITE);
    fixture.aged("package.json", &" ".repeat((1 << 20) + 1), 300);
    let output = check(&fixture);
    assert_refused(
        &output,
        "blastit check: entrypoint vite: package.json is larger than 1 MiB; a file this size is not a \
         package manifest, so check it",
    );
}

#[test]
fn a_bad_override_path_is_refused_by_the_parser() {
    let fixture = Fixture::new(
        "bad-target",
        "entrypoint vite \"vite.config.ts\" \"../dist\"\n\nview site \"/*\" {\n}\n",
    );
    let output = check(&fixture);
    assert_refused(
        &output,
        "blastit check: manifest ./Blastfile: 1:1: entrypoint vite: must not contain ..",
    );
}

#[test]
fn a_user_static_root_conflicts_with_the_vite_folder() {
    let fixture = Fixture::new(
        "root-conflict",
        "entrypoint vite\n\nstatic \"/\" {\n    root \"public\"\n}\n\nview site \"/*\" {\n}\n",
    );
    fixture.project(VITE_PACKAGE, Some("package-lock.json"));
    fixture.write("dist/index.html", "<!doctype html>\n");
    let output = check(&fixture);
    assert_refused(
        &output,
        "blastit check: entrypoint vite: static \"/\" conflicts with the built folder dist, which \
         entrypoint vite serves at /; remove one of them",
    );
}

#[test]
fn an_override_folder_without_an_index_names_the_file() {
    let fixture = Fixture::new(
        "override-folder",
        "entrypoint vite \"vite.config.ts\" \"build/client\"\n\nview site \"/*\" {\n}\n",
    );
    fixture.project(VITE_PACKAGE, Some("pnpm-lock.yaml"));
    let output = check(&fixture);
    assert_refused(
        &output,
        "blastit check: build/client/index.html is missing; run pnpm run build first",
    );
}

/// The adapter-node SvelteKit project: `build/handler.js` is its server.
const KIT_PACKAGE: &str = r#"{"dependencies":{"@sveltejs/kit":"2.0.0","@sveltejs/adapter-node":"5.0.0"},"devDependencies":{"vite":"6.0.0"},"scripts":{"build":"vite build"}}"#;

#[cfg(feature = "node")]
#[test]
fn a_sveltekit_adapter_node_server_passes_the_node_gate() {
    let fixture = Fixture::new("kit-server", VITE);
    fixture.project(KIT_PACKAGE, Some("package-lock.json"));
    fixture.write("build/handler.js", "export const handler = 1;\n");
    let output = check(&fixture);
    assert_gates_passed(&output);
    assert!(fixture.sentinels().is_empty(), "{:?}", fixture.sentinels());
}

#[cfg(feature = "node")]
#[test]
fn a_missing_sveltekit_server_names_the_file_and_the_npm_build() {
    let fixture = Fixture::new("kit-missing", VITE);
    fixture.project(KIT_PACKAGE, Some("package-lock.json"));
    let output = check(&fixture);
    assert_refused(
        &output,
        "blastit check: build/handler.js is missing; run npm run build first",
    );
}

#[cfg(feature = "node")]
#[test]
fn an_override_server_module_passes_the_node_gate() {
    let fixture = Fixture::new(
        "override-server",
        "entrypoint vite \"vite.config.ts\" \"build/server/handler.mjs\"\n\nview site \"/*\" {\n}\n",
    );
    fixture.project(VITE_PACKAGE, Some("pnpm-lock.yaml"));
    fixture.write("build/server/handler.mjs", "export const handler = 1;\n");
    let output = check(&fixture);
    assert_gates_passed(&output);
    assert!(fixture.sentinels().is_empty(), "{:?}", fixture.sentinels());
}

#[cfg(feature = "node")]
#[test]
fn an_override_file_serves_an_unknown_framework_through_the_node_gate() {
    let fixture = Fixture::new(
        "express-override",
        "entrypoint vite \"vite.config.ts\" \"build/server/handler.mjs\"\n\nview site \"/*\" {\n}\n",
    );
    fixture.project(
        r#"{"dependencies":{"express":"5.0.0"},"devDependencies":{"vite":"6.0.0"}}"#,
        Some("package-lock.json"),
    );
    fixture.write("build/server/handler.mjs", "export const handler = 1;\n");
    let output = check(&fixture);
    assert_gates_passed(&output);
}

#[cfg(not(feature = "node"))]
#[test]
fn a_server_module_is_refused_by_a_build_without_node_support() {
    let fixture = Fixture::new("kit-no-node", VITE);
    fixture.project(KIT_PACKAGE, Some("package-lock.json"));
    fixture.write("build/handler.js", "export const handler = 1;\n");
    let output = check(&fixture);
    assert_refused(
        &output,
        "blastit check: entrypoint vite: this build has no Node support (built without feature \
         \"node\"), so it cannot run the server build/handler.js; build with the node feature",
    );
}

// --- accepted: the build is there and fresh, and the check proceeds -----------------------

#[test]
fn a_fresh_convention_folder_is_one_static_mount_and_the_check_runs_nothing() {
    let fixture = Fixture::new("convention", VITE);
    fixture.project(VITE_PACKAGE, Some("package-lock.json"));
    fixture.write("dist/index.html", "<!doctype html>\n");
    let output = check(&fixture);
    assert_gates_passed(&output);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert!(fixture.sentinels().is_empty(), "{:?}", fixture.sentinels());
}

#[test]
fn an_override_folder_is_served_and_wins_over_a_server_framework() {
    let fixture = Fixture::new(
        "override-folder-ok",
        "entrypoint vite \"vite.config.ts\" \"build/client\"\n\nview site \"/*\" {\n}\n",
    );
    fixture.project(
        r#"{"dependencies":{"express":"5.0.0"},"devDependencies":{"vite":"6.0.0"}}"#,
        Some("pnpm-lock.yaml"),
    );
    fixture.write("build/client/index.html", "<!doctype html>\n");
    let output = check(&fixture);
    assert_gates_passed(&output);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
}

#[test]
fn a_user_static_mount_below_the_root_stays_beside_the_vite_folder() {
    let fixture = Fixture::new(
        "static-below",
        "entrypoint vite\n\nstatic \"/assets\" {\n    root \"public\"\n}\n\nview site \"/*\" {\n}\n",
    );
    fixture.project(VITE_PACKAGE, Some("package-lock.json"));
    // `public/` is copied into the build, so it is written before the build it belongs to.
    fixture.write("public/app.js", "console.log(1);\n");
    fixture.write("dist/index.html", "<!doctype html>\n");
    let output = check(&fixture);
    assert_gates_passed(&output);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
}

// --- no project code runs in check (the root legs prove production) ------------------------

#[test]
fn no_project_code_runs_in_check() {
    // The config and the build script each record that they ran. Nothing runs either one.
    // An unprivileged production boot stops at its capability gate before it reads the
    // Blastfile, so it proves nothing here; the root legs boot production with a planted config.
    let fixture = Fixture::new("no-js", VITE);
    let config_sentinel = fixture.dir.join("sentinels").join("config-ran");
    let build_sentinel = fixture.dir.join("sentinels").join("build-ran");
    let package = format!(
        r#"{{"devDependencies":{{"vite":"6.0.0"}},"scripts":{{"build":": > '{}'"}}}}"#,
        build_sentinel.display()
    );
    fixture.project(&package, Some("package-lock.json"));
    fixture.write(
        "vite.config.js",
        &format!(
            "import fs from \"node:fs\";\nfs.writeFileSync({:?}, \"ran\");\nexport default {{}};\n",
            config_sentinel.display().to_string()
        ),
    );

    // A refused build: the check refuses, and it ran no code.
    let refused = check(&fixture);
    assert_eq!(refused.status.code(), Some(2), "{}", stderr(&refused));
    assert!(fixture.sentinels().is_empty(), "{:?}", fixture.sentinels());

    // An accepted build: the folder is fresh, the check passes, and it still ran no code.
    fixture.write("dist/index.html", "<!doctype html>\n");
    let accepted = check(&fixture);
    assert_eq!(accepted.status.code(), Some(0), "{}", stderr(&accepted));
    assert!(fixture.sentinels().is_empty(), "{:?}", fixture.sentinels());
    assert!(!config_sentinel.exists() && !build_sentinel.exists());
}

// --- uid-0 legs: a real production boot as root (`make e2e-root`) ---------------------------
//
// Each leg is `#[ignore]`d, so `cargo test` and `make fast-check` never run it. `make e2e-root`
// runs these under sudo with `--ignored`, and a leg run as another user fails naming that
// command. The build is the user's own step, not Blastit's: the leg installs the app with
// `npm ci` and builds it with `npm run build` through a root-owned copy of Node and npm, then
// boots the folder or the server exactly as an operator would deploy it. The fixtures live in
// the root-owned base `deployment::fixture_root` picks, so a leg's root-owned files are removed
// by the root process that made them when it passes, and kept with the panic when it fails.

#[cfg(all(feature = "python", feature = "node"))]
#[path = "common/boot.rs"]
#[allow(dead_code)]
mod boot;
#[cfg(all(feature = "python", feature = "node"))]
#[path = "common/deployment.rs"]
#[allow(dead_code)]
mod deployment;
#[cfg(all(feature = "python", feature = "node"))]
#[path = "common/exec.rs"]
#[allow(dead_code)]
mod exec;
#[cfg(all(feature = "python", feature = "node"))]
#[path = "common/nodes.rs"]
#[allow(dead_code)]
mod nodes;
#[cfg(all(feature = "python", feature = "node"))]
#[path = "common/ports.rs"]
#[allow(dead_code)]
mod ports;
#[cfg(all(feature = "python", feature = "node"))]
#[path = "common/root_legs.rs"]
#[allow(dead_code)]
mod root_legs;
#[cfg(all(feature = "python", feature = "node"))]
#[path = "common/views.rs"]
#[allow(dead_code)]
mod views;

#[cfg(all(feature = "python", feature = "node"))]
use boot::{BootCommand, Running};
#[cfg(all(feature = "python", feature = "node"))]
use deployment::{StagedBinary, StagedNode};
#[cfg(all(feature = "python", feature = "node"))]
use ports::{boot_on_free_port, free_port, lost_the_port};
#[cfg(all(feature = "python", feature = "node"))]
use root_legs::{refusal_of, require_root};
#[cfg(all(feature = "python", feature = "node"))]
use views::request_with;

/// The app fixtures the root legs build (`e2e/apps/node`).
#[cfg(all(feature = "python", feature = "node"))]
const APPS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../e2e/apps/node");

/// The uid range the root legs' views run under. No other leg runs at the same time
/// (`--test-threads=1`), so one base serves every leg.
#[cfg(all(feature = "python", feature = "node"))]
const ROOT_UID_BASE: u32 = 52_400;

/// How long a root boot may take to announce `ready` (a Node boot probes its entry first).
#[cfg(all(feature = "python", feature = "node"))]
const READY: Duration = Duration::from_secs(30);

/// The Blastfile of an `entrypoint vite` app: the built folder or server, and one catch-all view.
#[cfg(all(feature = "python", feature = "node"))]
const VITE_APP: &str = "entrypoint vite\n\nview site \"/*\" {}\n";

/// The Blastfile of the SvelteKit leg: the same catch-all, and `body raw unvalidated` because
/// SvelteKit parses its own POST bodies. Without a body clause a view answers a body with `413`.
#[cfg(all(feature = "python", feature = "node"))]
const SVELTEKIT_APP: &str = "entrypoint vite\n\nview site \"/*\" {\n    body raw unvalidated\n}\n";

/// The Blastfile of a vanilla app whose build writes `out/`, not `dist/` (the config names it).
#[cfg(all(feature = "python", feature = "node"))]
const OUTDIR_APP: &str = "entrypoint vite \"vite.config.js\" \"out\"\n\nview site \"/*\" {}\n";

/// The `vite.config.js` that renames the output folder to `out`.
#[cfg(all(feature = "python", feature = "node"))]
const RENAMED_OUTDIR: &str = "export default {\n  build: {\n    outDir: \"out\",\n  },\n};\n";

/// A root-owned fixture folder for one leg: the app copied in, and the leg's own Blastfile.
/// Source files only: `node_modules`, a built folder and the app's own Blastfile are not copied.
#[cfg(all(feature = "python", feature = "node"))]
fn app_fixture(tag: &str, app: &str, blastfile: &str) -> blastit_testkit::scratch::Scratch {
    let project = root_legs::fixture_in(&deployment::fixture_root(), tag, blastfile);
    copy_app(&Path::new(APPS).join(app), project.path());
    project
}

#[cfg(all(feature = "python", feature = "node"))]
fn copy_app(from: &Path, to: &Path) {
    blastit_testkit::fs::create_dirs(to).expect("create the app folder");
    for entry in fs::read_dir(from).expect("read the app") {
        let entry = entry.expect("read an app entry");
        let name = entry.file_name();
        if matches!(
            name.to_str(),
            Some("node_modules" | "build" | "dist" | ".svelte-kit" | "Blastfile")
        ) {
            continue;
        }
        let target = to.join(&name);
        if entry.file_type().expect("an app entry's type").is_dir() {
            copy_app(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).expect("copy an app file");
            fs::set_permissions(&target, fs::Permissions::from_mode(0o644))
                .expect("an app file's mode");
        }
    }
}

/// The root-owned Node and npm this leg installs and builds with. The copy is what runs, and it is
/// probed as the copy: the caller's own binary never runs as uid 0.
#[cfg(all(feature = "python", feature = "node"))]
fn staged_node(tag: &str) -> StagedNode {
    let (path, _origin) = nodes::node_candidates()
        .into_iter()
        .next()
        .expect("a Node to stage");
    let node = StagedNode::new(tag, &path);
    let _ = nodes::probe_node(&node.path(), "the staged copy");
    node
}

/// The user's own build step: `npm ci`, then `npm run build`, through the staged Node.
#[cfg(all(feature = "python", feature = "node"))]
fn install_and_build(node: &StagedNode, project: &Path) {
    node.install(project);
    node.run(project, &["run", "build"]);
}

/// `POST /form` with `headers` and `body`, sent with `Host: 127.0.0.1:<port>`. The port belongs in
/// `Host`: adapter-node derives the request's origin from it, and `request_with` omits it, so a
/// same-origin `Origin` would read as cross-origin.
#[cfg(all(feature = "python", feature = "node"))]
fn post_form_on_host(port: u16, headers: &[(&str, &str)], body: &str) -> views::Response {
    let host = format!("127.0.0.1:{port}");
    let wire = views::frame(
        &host,
        "POST",
        "/form",
        headers,
        views::Body::Length(body.as_bytes()),
    );
    views::round_trip(port, &wire, views::REQUEST_TIMEOUT)
        .expect("an answer to a form POST on the boot's own host")
}

/// A production boot as root, announced `ready` on a fixture-chosen port. A lost port is retried on
/// a fresh one, as `Deployment` retries it. `node` names the staged Node a server module needs.
#[cfg(all(feature = "python", feature = "node"))]
fn serve(binary: &StagedBinary, project: &Path, node: Option<&Path>) -> Running {
    boot_on_free_port(
        |port| {
            let mut command = BootCommand::new(binary.path())
                .host("blastit.test")
                .dir(project)
                .env("PORT", port.to_string())
                .env("BLASTIT_MANIFEST", project.join("Blastfile"))
                .env("BLASTIT_UID_BASE", ROOT_UID_BASE.to_string());
            if let Some(node) = node {
                command = command.env("BLASTIT_NODE", node);
            }
            let mut running = command.spawn(port);
            running
                .wait_event_on_stdout("ready", READY)
                .map(|_| running)
        },
        |booted: &Result<Running, String>| booted.as_ref().is_err_and(|text| lost_the_port(text)),
    )
    .unwrap_or_else(|text| panic!("the boot did not announce ready:\n{text}"))
}

/// A production boot as root that must refuse: exit `1`, the sentence on one stream, and nothing
/// listening on the port it was given. Returns the sentence.
#[cfg(all(feature = "python", feature = "node"))]
fn refused(binary: &StagedBinary, project: &Path) -> String {
    let port = free_port();
    let mut child = Command::new(binary.path())
        .env_clear()
        .env("PORT", port.to_string())
        .env("BLASTIT_MANIFEST", project.join("Blastfile"))
        .env("BLASTIT_UID_BASE", ROOT_UID_BASE.to_string())
        .current_dir(project)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run blastit");
    let output = blastit_testkit::child::output(&mut child, root_legs::BOOT);
    let text = refusal_of(
        &String::from_utf8_lossy(&output.stdout),
        &String::from_utf8_lossy(&output.stderr),
    );
    assert_eq!(
        output.status.code(),
        Some(1),
        "a refused boot exits 1: {text}"
    );
    assert!(
        std::net::TcpStream::connect(("127.0.0.1", port)).is_err(),
        "a refused boot must not listen on {port}: {text}"
    );
    text
}

/// The hashed script the built `index.html` names, as a path (`/assets/index-….js`).
#[cfg(all(feature = "python", feature = "node"))]
fn asset_path(index: &str) -> String {
    let start = index
        .find("/assets/")
        .expect("the built index names a hashed asset");
    let rest = &index[start..];
    let end = rest.find('"').expect("the asset path ends with a quote");
    rest[..end].to_owned()
}

#[cfg(all(feature = "python", feature = "node"))]
#[test]
#[ignore = "needs uid 0: run make e2e-root"]
fn a_root_boot_serves_a_vite_folder_as_one_static_mount() {
    require_root("a_root_boot_serves_a_vite_folder_as_one_static_mount");
    let project = app_fixture("vanilla", "vite-vanilla", VITE_APP);
    let node = staged_node("vanilla");
    install_and_build(&node, project.path());
    // A dotfile in the built folder: the static mount must refuse it, not serve it.
    fs::write(project.path().join("dist/.env"), "SECRET=hunter2\n").expect("a dotfile in dist");
    let imported = project.path().join("config-imported");
    plant_config(project.path(), "vite.config.js", &imported);
    let binary = StagedBinary::new("vanilla");
    let boot = serve(&binary, project.path(), None);

    let index = boot.get("/");
    assert_eq!(index.status, 200, "{}", boot.transcript());
    assert!(
        index.body.contains("<div id=\"app\">"),
        "the index is the built page: {}",
        index.body
    );
    let asset = asset_path(&index.body);
    assert_eq!(
        boot.get(&asset).status,
        200,
        "the hashed asset {asset} is served"
    );
    let fallback = boot.get("/some/client/route");
    assert_eq!(fallback.status, 200, "{}", boot.transcript());
    assert_eq!(
        fallback.body, index.body,
        "a client route answers with index.html"
    );
    let dotfile = boot.get("/.env");
    assert_eq!(dotfile.status, 404, "a dotfile is refused");
    assert!(
        !dotfile.body.contains("hunter2"),
        "the dotfile's contents never reach the client"
    );
    // The project's own files are not published. An unknown path falls back to index.html (the
    // SPA rule), so the check is that the package manifest's text never reaches the client.
    let package = boot.get("/package.json");
    assert!(
        !package.body.contains("devDependencies"),
        "package.json is not served: {}",
        package.body
    );
    assert!(
        !imported.exists(),
        "production imported the planted vite config"
    );
}

/// Overwrites the project's Vite config, after the build, with one that writes `sentinel` when
/// it is imported. The file is dated an hour back: a config newer than the build is a source, so
/// the boot would refuse the build as stale. Production never imports it.
#[cfg(all(feature = "python", feature = "node"))]
fn plant_config(project: &Path, name: &str, sentinel: &Path) {
    let body = format!(
        "import fs from \"node:fs\";\nfs.writeFileSync({:?}, \"ran\");\nexport default {{}};\n",
        sentinel.display().to_string()
    );
    let path = project.join(name);
    fs::write(&path, body).expect("the planted config");
    fs::File::options()
        .write(true)
        .open(&path)
        .expect("open the planted config")
        .set_modified(SystemTime::now() - Duration::from_secs(3600))
        .expect("date the planted config");
}

#[cfg(all(feature = "python", feature = "node"))]
#[test]
#[ignore = "needs uid 0: run make e2e-root"]
fn a_root_boot_serves_an_override_folder_after_its_outdir_is_renamed() {
    require_root("a_root_boot_serves_an_override_folder_after_its_outdir_is_renamed");
    let project = app_fixture("outdir", "vite-vanilla", OUTDIR_APP);
    fs::write(project.path().join("vite.config.js"), RENAMED_OUTDIR).expect("the renamed config");
    let node = staged_node("outdir");
    install_and_build(&node, project.path());
    assert!(
        project.path().join("out/index.html").is_file(),
        "the build wrote out/"
    );
    assert!(
        !project.path().join("dist").exists(),
        "no dist/ was written"
    );
    let binary = StagedBinary::new("outdir");
    let boot = serve(&binary, project.path(), None);
    let index = boot.get("/");
    assert_eq!(index.status, 200, "{}", boot.transcript());
    assert!(
        index.body.contains("<div id=\"app\">"),
        "the override folder is served: {}",
        index.body
    );
}

#[cfg(all(feature = "python", feature = "node"))]
#[test]
#[ignore = "needs uid 0: run make e2e-root"]
fn a_root_boot_serves_a_sveltekit_adapter_node_app_on_get_and_post() {
    require_root("a_root_boot_serves_a_sveltekit_adapter_node_app_on_get_and_post");
    // The official scaffold (`sveltekit-scaffold`, whose `vite.config.ts` wires adapter-node), then
    // the routes the legs call (`sveltekit`, an overlay with no package.json or config), then the
    // user's own install and build. Nothing here edits the scaffold's config.
    let project = root_legs::fixture_in(&deployment::fixture_root(), "sveltekit", SVELTEKIT_APP);
    copy_app(&Path::new(APPS).join("sveltekit-scaffold"), project.path());
    copy_app(&Path::new(APPS).join("sveltekit"), project.path());
    let node = staged_node("sveltekit");
    install_and_build(&node, project.path());
    assert!(
        project.path().join("build/handler.js").is_file(),
        "adapter-node wrote build/handler.js"
    );
    let imported = project.path().join("config-imported");
    plant_config(project.path(), "vite.config.ts", &imported);
    let binary = StagedBinary::new("sveltekit");
    let boot = serve(&binary, project.path(), Some(&node.path()));
    let port = boot.port;

    let hello = boot.get("/hello");
    assert_eq!(hello.status, 200, "{}", boot.transcript());
    assert_eq!(hello.body, "hello from sveltekit");

    let echo = request_with(
        port,
        "POST",
        "/echo",
        &[("Content-Type", "application/json")],
        Some("ping"),
    )
    .expect("an answer to POST /echo");
    assert_eq!(echo.body, "echo:ping", "the adapter reads the POST body");

    let origin = format!("http://127.0.0.1:{port}");
    let form = post_form_on_host(
        port,
        &[
            ("Content-Type", "application/x-www-form-urlencoded"),
            ("Origin", origin.as_str()),
        ],
        "name=grace",
    );
    assert_eq!(
        form.status,
        200,
        "the same-origin form passes: {}",
        boot.transcript()
    );
    assert!(form.body.contains("grace"), "the action ran: {}", form.body);

    let foreign = post_form_on_host(
        port,
        &[
            ("Content-Type", "application/x-www-form-urlencoded"),
            ("Origin", "https://evil.example"),
        ],
        "name=grace",
    );
    assert_eq!(foreign.status, 403, "SvelteKit's CSRF check still runs");
    assert!(
        !imported.exists(),
        "production imported the planted vite config"
    );
}

#[cfg(all(feature = "python", feature = "node"))]
#[test]
#[ignore = "needs uid 0: run make e2e-root"]
fn a_root_boot_refuses_a_missing_build_naming_the_file_and_the_command() {
    require_root("a_root_boot_refuses_a_missing_build_naming_the_file_and_the_command");
    let project = app_fixture("missing", "vite-vanilla", VITE_APP);
    let binary = StagedBinary::new("missing");
    let text = refused(&binary, project.path());
    assert!(
        text.contains("dist/index.html is missing; run npm run build first"),
        "the refusal names the file and the build: {text}"
    );
}

#[cfg(all(feature = "python", feature = "node"))]
#[test]
#[ignore = "needs uid 0: run make e2e-root"]
fn a_root_boot_refuses_a_build_older_than_its_package_json() {
    require_root("a_root_boot_refuses_a_build_older_than_its_package_json");
    let project = app_fixture("stale", "vite-vanilla", VITE_APP);
    let node = staged_node("stale");
    install_and_build(&node, project.path());
    // `touch package.json`: the same bytes under a later modification time.
    std::thread::sleep(Duration::from_millis(1100));
    let package = fs::read(project.path().join("package.json")).expect("read package.json");
    fs::write(project.path().join("package.json"), package).expect("touch package.json");
    let binary = StagedBinary::new("stale");
    let text = refused(&binary, project.path());
    assert!(
        text.contains("dist/index.html is older than package.json; run npm run build first"),
        "the refusal names the newer source and the build: {text}"
    );
}
