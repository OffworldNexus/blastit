//! The project directories the Node legs boot, made under `CARGO_TARGET_TMPDIR` so
//! the checkout is never written to. Each copy is fresh for its test: a leftover from
//! an earlier run (CI's cache restores `target/`) is removed first, so an incomplete
//! `node_modules` never survives into a boot.
//!
//! * [`prepared_app`]: a websocket fixture from `blastit-view-node`, its `Blastfile`
//!   and files written over it, and its lock installed. Nothing is built.
//! * [`prepared_served`]: a dev or prod app from `e2e/apps/node`, prepared as
//!   [`Served`] says.
//! * [`plain_project`]: the Python and PHP refusals' project, with no Node
//!   dependencies.

#![allow(dead_code)] // each suite uses its own subset (see `node_boot.rs`)

use std::fs;
use std::os::unix::fs::PermissionsExt;
#[cfg(feature = "node")]
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
#[cfg(feature = "node")]
use std::process::Command;

#[cfg(feature = "node")]
use super::NodeUnderTest;
use super::target_tmp;

/// The Node app fixtures (`e2e/apps/node`).
#[cfg(feature = "node")]
pub const APPS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../e2e/apps/node");

/// How a leg's app is prepared. `FromSource` is `blastit dev`: the sources are copied
/// and served as they are (Vite or the entry answers), and nothing is built. `Built` is
/// the production shape: the app is built (`npm run build` where it has one), and the
/// built entry is what the boot serves.
#[cfg(feature = "node")]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Served {
    FromSource,
    Built,
}

/// The `PATH` a Node leg's npm runs under: the Node's own `bin` first.
#[cfg(feature = "node")]
pub fn node_path(node: &NodeUnderTest) -> String {
    let bin = node.path.parent().expect("node has a bin directory");
    format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    )
}

/// A fresh project for one websocket test: the fixture's sources copied in, the
/// `Blastfile` and `files` written over them, and its lock installed with `npm ci`.
/// Nothing is built: `blastit dev` serves from source.
#[cfg(feature = "node")]
pub fn prepared_app(
    fixture: &str,
    test: &str,
    node: &NodeUnderTest,
    blastfile: &str,
    files: &[(&str, &str)],
) -> PathBuf {
    let dest = target_tmp("node-ws-apps").join(format!("{fixture}-{test}"));
    install_fresh(&dest, &fixture_dir(fixture), &node_path(node));
    write_project(&dest, blastfile, files);
    dest
}

/// A fresh project whose app sits in `folder` under the project root (`#543`: the config
/// folder is the Vite root, so the app is what `entrypoint vite "<folder>/<config>"` serves).
/// The app's sources are copied into `folder` and installed there with `npm ci`; the
/// Blastfile and the config are written by each boot's restore, since they are the leg's own.
#[cfg(feature = "node")]
pub fn prepared_in_folder(app: &str, folder: &str, test: &str, node: &NodeUnderTest) -> PathBuf {
    let dest = target_tmp("node-dev-apps").join(format!("{app}-{test}"));
    install_fresh(
        &dest.join(folder),
        &Path::new(APPS).join(app),
        &node_path(node),
    );
    dest
}

/// A fresh copy of the npm workspaces monorepo `app` (`#578`), installed with `npm ci` at
/// its root, so the Vite that npm hoists sits one or more folders above the member
/// `member`. Returns the member's folder: the Blastfile's folder, and the Vite root a
/// `blastit dev` boot serves.
#[cfg(feature = "node")]
pub fn prepared_monorepo(app: &str, member: &str, test: &str, node: &NodeUnderTest) -> PathBuf {
    let dest = target_tmp("node-dev-apps").join(format!("{app}-{test}"));
    install_fresh(&dest, &Path::new(APPS).join(app), &node_path(node));
    dest.join(member)
}

/// Puts the Vite major matrix's sources back into `project` (`#613`): the Vite 8 scaffold
/// `vite-<tpl>` copied over it, then the `major`'s own manifest and lock. Every boot of a leg starts
/// here, so an edit an earlier boot saved is overwritten, and the optimizer's cache under
/// `node_modules/.vite` is removed, so a boot's dependencies are optimized by that boot.
#[cfg(feature = "node")]
pub fn restore_vite_major(major: u8, tpl: &str, project: &Path) {
    copy_tree(&Path::new(APPS).join(format!("vite-{tpl}")), project);
    if major != 8 {
        let overlay = Path::new(APPS)
            .join("vite-matrix")
            .join(format!("v{major}"))
            .join(tpl);
        copy_tree(&overlay, project);
    }
    remove_tree(&project.join("node_modules/.vite"));
}

/// A fresh project for the Vite major matrix (`#613`): the Vite 8 scaffold `vite-<tpl>`'s sources,
/// with the `major`'s own `package.json` and lock overlaid from `vite-matrix/v<major>/<tpl>`, then
/// installed with `npm ci`. Version 8 keeps the scaffold's own lock. When `BLASTIT_VITE_CANARY` is
/// set, that Vite version is then installed over the lock without saving it (the canary run). The
/// project is not built: a leg boots it from source, or builds it itself.
#[cfg(feature = "node")]
pub fn prepared_vite_major(major: u8, tpl: &str, test: &str, node: &NodeUnderTest) -> PathBuf {
    let dest = target_tmp("node-vite-matrix").join(format!("v{major}-{tpl}-{test}"));
    remove_tree(&dest);
    restore_vite_major(major, tpl, &dest);
    let path = node_path(node);
    npm(&dest, &path, &["ci", "--no-audit", "--no-fund"]);
    if let Ok(version) = std::env::var("BLASTIT_VITE_CANARY") {
        let spec = format!("vite@{version}");
        npm(
            &dest,
            &path,
            &[
                "install",
                "--no-save",
                "--legacy-peer-deps",
                "--no-audit",
                "--no-fund",
                spec.as_str(),
            ],
        );
    }
    dest
}

/// Replaces `dest` with a fresh copy of the sources at `src`, then installs its lock
/// with `npm ci` under `path`, which must succeed.
#[cfg(feature = "node")]
fn install_fresh(dest: &Path, src: &Path, path: &str) {
    remove_tree(dest);
    copy_tree(src, dest);
    npm(dest, path, &["ci", "--no-audit", "--no-fund"]);
}

/// `crates/blastit-view-node/tests/fixtures/<name>`.
#[cfg(feature = "node")]
fn fixture_dir(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../blastit-view-node/tests/fixtures")
        .join(name)
}

/// The project a dev or prod leg boots, for one test, on `node`. See [`Served`].
///
/// The SvelteKit and React Router projects are official scaffolds, each with this
/// repository's routes overlaid (see [`scaffold_sveltekit`] and [`scaffold_react_router`]).
/// The React Router project is kept only while its marker and `node_modules` are both
/// present. Every other app's copy is rebuilt from its fixture each time, and a failing
/// install panics with npm's own output.
#[cfg(feature = "node")]
pub fn prepared_served(served: Served, app: &str, test: &str, node: &NodeUnderTest) -> PathBuf {
    let root = match served {
        Served::FromSource => "node-dev-apps",
        Served::Built => "node-apps",
    };
    let dest = target_tmp(root).join(format!("{app}-{test}"));
    let path = node_path(node);
    let source = Path::new(APPS).join(app);
    match app {
        "react-router" => scaffold_react_router(&dest, &source, &path, served),
        "sveltekit" => scaffold_sveltekit(&dest, &source, &path, served),
        // The Hono app has no build: its file is its own entry.
        _ => install_fresh(&dest, &source, &path),
    }
    // The pins refuse a group- or other-writable entry (ADR-0018 §4): a file written
    // under a `002` umask is `0664`, so each entry is set to `0644`.
    for entry in ["build/handler.js", "handler.mjs", "server/handler.mjs"] {
        if dest.join(entry).is_file() {
            fs::set_permissions(dest.join(entry), fs::Permissions::from_mode(0o644))
                .expect("entry mode");
        }
    }
    dest
}

/// The Blastfile a `blastit dev` boot of a Vite-served app is given: one view and no
/// entry, so Vite answers every request (`ADR-0018` point 6). The built shape keeps the
/// fixture's own Blastfile, which names the entry.
#[cfg(feature = "node")]
pub const VITE_DEV_BLASTFILE: &str = "view site \"/*\" {\n    body raw unvalidated\n}\n";

/// The Blastfile of the official SvelteKit scaffold's dev leg: the two lines a developer
/// writes, one view with no body clause and no entrypoint (`ADR-0018` point 6, #520).
#[cfg(feature = "node")]
pub const SCAFFOLD_DEV_BLASTFILE: &str = "view site \"/*\" {\n}\n";

/// The official SvelteKit scaffold, `e2e/apps/node/sveltekit-scaffold`: `sv`'s minimal
/// template with the `adapter-node` add-on (see `vite-scaffolds.md`).
#[cfg(feature = "node")]
pub const SVELTEKIT_SCAFFOLD: &str = "sveltekit-scaffold";

/// The production Blastfile of the SvelteKit leg: the handler `npm run build` writes
/// (`adapter-node`), and a raw body, since the leg posts one the handler parses.
#[cfg(feature = "node")]
const SVELTEKIT_BUILT_BLASTFILE: &str = "app \"sveltekit\"\n\nentrypoint node \"build/handler.js\"\n\nview site \"/*\" {\n    body raw unvalidated\n}\n";

/// Whether `blastit dev` serves this app through Vite alone, so its dev Blastfile has no
/// entrypoint. The Hono app is served as its entry and keeps its own.
#[cfg(feature = "node")]
pub fn vite_served(app: &str) -> bool {
    matches!(app, "sveltekit" | SVELTEKIT_SCAFFOLD | "react-router")
}

/// Writes the dev Blastfile `app` is served with, as the pins require (`0644`): the
/// scaffold's [`SCAFFOLD_DEV_BLASTFILE`], else [`VITE_DEV_BLASTFILE`], which the overlay's
/// routes need because they post raw bodies.
#[cfg(feature = "node")]
pub fn write_vite_dev_blastfile(project: &Path, app: &str) {
    let text = if app == SVELTEKIT_SCAFFOLD {
        SCAFFOLD_DEV_BLASTFILE
    } else {
        VITE_DEV_BLASTFILE
    };
    let blastfile = project.join("Blastfile");
    fs::write(&blastfile, text).expect("the dev Blastfile");
    fs::set_permissions(&blastfile, fs::Permissions::from_mode(0o644)).expect("the Blastfile mode");
}

/// The React Router project: the official scaffold this repository commits as
/// `e2e/apps/node/react-router-scaffold` (`create-react-router@8.5.3`, see
/// `vite-scaffolds.md`), installed from its lock, then this fixture's `Blastfile` and
/// handler over it. A `Built` project is also built; a `FromSource` project keeps the
/// fixture's routes, which `blastit dev` serves from source.
#[cfg(feature = "node")]
fn scaffold_react_router(dest: &Path, source: &Path, path: &str, served: Served) {
    let marker = match served {
        Served::FromSource => "app/routes/home.tsx",
        Served::Built => "build/server/index.js",
    };
    let ready = dest.join(marker).is_file() && dest.join("node_modules").is_dir();
    if !ready {
        #[expect(
            clippy::disallowed_methods,
            reason = "a fixed-path app copy under CARGO_TARGET_TMPDIR, replaced whole before its test: a cache keyed by name, not a per-run scratch tree"
        )]
        let _ = fs::remove_dir_all(dest);
        copy_tree(&Path::new(APPS).join("react-router-scaffold"), dest);
        npm(dest, path, &["ci", "--no-audit", "--no-fund"]);
        if served == Served::Built {
            npm(dest, path, &["run", "build"]);
        }
    }
    if served == Served::FromSource {
        copy_tree(&source.join("app"), &dest.join("app"));
    }
    fs::copy(source.join("Blastfile"), dest.join("Blastfile")).expect("copy Blastfile");
    blastit_testkit::fs::create_dirs(&dest.join("server")).expect("server directory");
    fs::copy(source.join("handler.mjs"), dest.join("server/handler.mjs")).expect("copy handler");
}

/// The SvelteKit project: the official scaffold this repository commits as
/// `e2e/apps/node/sveltekit-scaffold`, installed from its lock, with the overlay at
/// `overlay` (this fixture's routes, `e2e/apps/node/sveltekit`) copied over it. The
/// overlay goes in before `npm ci`, so the scaffold's `prepare` script sees the routes.
/// A `Built` project is also built (`npm run build` writes `build/handler.js`) and gets
/// the production Blastfile that names it; a `FromSource` project gets the dev Blastfile
/// its leg writes (`write_vite_dev_blastfile`).
#[cfg(feature = "node")]
fn scaffold_sveltekit(dest: &Path, overlay: &Path, path: &str, served: Served) {
    remove_tree(dest);
    copy_tree(&Path::new(APPS).join(SVELTEKIT_SCAFFOLD), dest);
    copy_tree(overlay, dest);
    npm(dest, path, &["ci", "--no-audit", "--no-fund"]);
    if served == Served::Built {
        write_project(dest, SVELTEKIT_BUILT_BLASTFILE, &[]);
        npm(dest, path, &["run", "build"]);
    }
}

/// A project with no Node dependencies (the Python and PHP legs): its `Blastfile`
/// and `files`, freshly written.
#[cfg(any(feature = "python", feature = "php"))]
pub fn plain_project(test: &str, blastfile: &str, files: &[(&str, &str)]) -> PathBuf {
    let dest = target_tmp("plain-projects").join(test);
    remove_tree(&dest);
    write_project(&dest, blastfile, files);
    dest
}

/// Removes `dir` and everything under it; a directory that is not there is fine.
#[expect(
    clippy::disallowed_methods,
    reason = "removes a fixed-path fixture copy before it is rebuilt: under CARGO_TARGET_TMPDIR and keyed by name, so a cache, not a per-run scratch tree"
)]
pub fn remove_tree(dir: &Path) {
    if let Err(err) = fs::remove_dir_all(dir) {
        assert!(
            err.kind() == std::io::ErrorKind::NotFound,
            "remove {}: {err}",
            dir.display()
        );
    }
}

/// Writes `blastfile` and `files` under `dir`, each `0644` (the pins refuse a group-
/// or other-writable entry, ADR-0018 §4).
pub fn write_project(dir: &Path, blastfile: &str, files: &[(&str, &str)]) {
    blastit_testkit::fs::create_dirs(dir).expect("the project directory");
    let mut all: Vec<(&str, &str)> = vec![("Blastfile", blastfile)];
    all.extend_from_slice(files);
    for (name, body) in all {
        let path = dir.join(name);
        if let Some(parent) = path.parent() {
            blastit_testkit::fs::create_dirs(parent).expect("a project subdirectory");
        }
        fs::write(&path, body).expect("a project file");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("a file mode");
    }
}

/// Copies an app's sources, leaving out what a build or an install produces.
#[cfg(feature = "node")]
pub fn copy_tree(from: &Path, to: &Path) {
    blastit_testkit::fs::create_dirs(to).expect("create the copy");
    for entry in fs::read_dir(from).expect("read the app source") {
        let entry = entry.expect("read an entry");
        let name = entry.file_name();
        if name == "node_modules" || name == "build" {
            continue;
        }
        let target = to.join(&name);
        if entry.file_type().expect("entry type").is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).expect("copy a source file");
            fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).expect("file mode");
        }
    }
}

/// `npm` in `dir` under `path`, which must succeed. The run is spawned in its own process
/// group. At the probe limit (`BLASTIT_PROBE_TIMEOUT_MS`) the group is killed, which reaches
/// the processes still in npm's group (its lifecycle children), and the case fails naming the
/// command. A harness killed outright cannot do that, and can orphan npm.
#[cfg(feature = "node")]
pub fn npm(dir: &Path, path: &str, args: &[&str]) {
    let mut child = Command::new("npm")
        .env("PATH", path)
        .current_dir(dir)
        .args(args)
        .process_group(0)
        .spawn()
        .expect("run npm");
    let limit = super::lab::probe_limit();
    match blastit_testkit::child::wait_group_or_kill(&mut child, limit) {
        Some(status) => assert!(status.success(), "npm {args:?} failed in {}", dir.display()),
        None => panic!(
            "npm {args:?} in {} did not finish within {limit:?} (BLASTIT_PROBE_TIMEOUT_MS): \
             its process group was killed",
            dir.display()
        ),
    }
}
