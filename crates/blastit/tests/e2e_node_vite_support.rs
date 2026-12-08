#![allow(clippy::unwrap_used, clippy::expect_used)]
// The Vite support policy is the Node view's and `blastit dev`'s, and both are the `node` feature's.
#![cfg(feature = "node")]
//! The Vite majors `blastit dev` supports (#613, #656): 6, 7 and 8, a prerelease of one counting.
//! The policy is checked twice, and this suite proves both halves:
//!
//! * a Vite outside 6, 7 and 8 (5.4.0, 9.0.0) is refused at boot (#656): `blastit dev` exits
//!   `1` before `ready`, writes nothing to stdout, and names the version, the supported set and
//!   the command to fix on stderr. No view starts, so no request is answered. A Vite whose
//!   `package.json` names no readable version is refused by its own sentence, which never echoes
//!   the file's text;
//! * a Vite that changes after the boot is refused by the view on its restart, with the same
//!   sentence from the view's own line (#656);
//! * a Vite no view runs is not refused: a static-only Blastfile starts beside a Vite 5.4.0
//!   install (#656);
//! * a Vite of a supported major that lacks one internal the view relies on is refused by
//!   that internal's name, by the view, on its first start. That refusal also proves the
//!   version passed the boot gate. Each internal of the list is missing in turn, on 6.0.0,
//!   7.0.0 or 8.4.0-beta.2 (a prerelease of a supported major passes both gates).
//!   `module.file` and `module.importers` are checked after the first request that loads a
//!   module, so their stub loads one on each request, as Vite's transform does.
//!
//! Each case is a real `blastit dev` on a stub `node_modules/vite` written to disk: a
//! `package.json` naming the version, and for the internals cases an `index.js` whose
//! `createServer` returns what the view reads, minus the one internal the case names. No
//! mock trait and no listener is involved.
//! `TESTING_PLAN.md`: "One command to develop".

use std::fs;
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::Duration;

/// The Node boots and project copies (shared with `e2e_node_vite.rs`).
#[path = "common/node_boot.rs"]
mod node_boot;
/// The loopback ports the boots are given.
#[path = "common/ports.rs"]
mod ports;
/// The HTTP reader the Node boots share.
#[path = "common/views.rs"]
#[allow(dead_code)]
mod views;

use node_boot::{Boot, dev_refusal, lab, node_env, nodes_under_test, remove_tree, write_project};

/// The Blastfile every stub case writes: one view and no entry, so Vite answers every request.
const BLASTFILE: &str = "view site \"/*\" {\n}\n";
/// The stub's `package.json`: `VERSION` is replaced with the case's version.
const PACKAGE: &str =
    r#"{"name":"vite","version":"VERSION","type":"module","exports":{".":"./index.js"}}"#;
/// Where a case's missing internal is named in [`STUB_INDEX`] (replaced, then the file is written).
const MISSING_PLACEHOLDER: &str = "__MISSING__";
/// The stub's `index.js`: the `createServer` and the `DevEnvironment` the view checks, each
/// present unless the case names it as missing. The object shape mirrors what a real Vite
/// returns (`environments.client` with its `moduleGraph`, `pluginContainer`, `watcher`, the
/// `config.server.hmr.server` emitter), so a stub that lacks nothing but the named internal
/// passes every other check, and the refusal can only be the one named.
const STUB_INDEX: &str = r#"const MISSING = '__MISSING__';
const has = (name) => name !== MISSING;
export class DevEnvironment {}
if (has('DevEnvironment.prototype.listen')) {
  DevEnvironment.prototype.listen = async function listen() {};
}
export async function createServer(options) {
  // The graph is empty until a request loads a module (as Vite's transform does).
  const modules = new Map();
  const loadModule = (url) =>
    modules.set(url, {
      file: has('module.file') ? '/app/main.js' : undefined,
      importers: has('module.importers') ? new Set() : undefined,
    });
  const moduleGraph = {
    idToModuleMap: has('moduleGraph.idToModuleMap') ? modules : undefined,
    getModulesByFile: has('moduleGraph.getModulesByFile') ? () => [] : undefined,
    invalidateModule: has('moduleGraph.invalidateModule') ? () => {} : undefined,
  };
  const client = Object.assign(new DevEnvironment(), {
    moduleGraph,
    pluginContainer: { buildStart: has('pluginContainer.buildStart') ? async () => {} : undefined },
  });
  return {
    config: has('config')
      ? { server: { hmr: { server: has('config.server.hmr.server') ? options.server.hmr.server : undefined } } }
      : undefined,
    environments: has('environments.client') ? { client } : {},
    middlewares: has('middlewares')
      ? (req, res, next) => {
          loadModule(req.url);
          next();
        }
      : undefined,
    transformIndexHtml: has('transformIndexHtml') ? async (url, html) => html : undefined,
    ssrLoadModule: has('ssrLoadModule') ? async () => ({}) : undefined,
    watcher: { listeners: has('watcher.listeners') ? () => [] : undefined },
  };
}
"#;

/// The stub's `package.json` for a Vite of `version`, as a real install has it.
fn package_of(version: &str) -> String {
    PACKAGE.replace("VERSION", version)
}

/// The stub's `index.js` with `missing` as the internal it lacks (`""` lacks none).
fn stub_index(missing: &str) -> String {
    STUB_INDEX.replace(MISSING_PLACEHOLDER, missing)
}

/// Writes a project whose only Vite is the stub `package` (its `package.json`), with `index` as
/// its `index.js` when the case has one, and `extra` files beside them. Returns its folder.
fn stub_project(tag: &str, package: &str, index: Option<&str>, extra: &[(&str, &str)]) -> PathBuf {
    let project = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("node-vite-support")
        .join(tag);
    remove_tree(&project);
    let mut files = vec![
        ("index.html", "<p>stub</p>\n"),
        ("node_modules/vite/package.json", package),
    ];
    if let Some(index) = index {
        files.push(("node_modules/vite/index.js", index));
    }
    files.extend_from_slice(extra);
    write_project(&project, BLASTFILE, &files);
    project
}

/// The fix both refusal sentences end with, for the install in `folder` (`#656`).
fn fix(folder: &Path) -> String {
    format!(
        "install one of them in {} with your package manager (for example npm install vite@8 there), then start blastit dev again",
        folder.display()
    )
}

/// The sentence a Vite outside the supported majors is refused with (`#656`). `head` is the
/// caller's: `blastit dev: ` at startup, `blastit view: ` on a restart.
fn unsupported(head: &str, version: &str, folder: &Path) -> String {
    format!(
        "{head}vite {version} is installed in {}/node_modules; blastit dev supports vite 6, 7 and 8: {}",
        folder.display(),
        fix(folder)
    )
}

/// The sentence a Vite whose `package.json` names no readable version is refused with (`#656`).
fn no_readable_version(head: &str, folder: &Path) -> String {
    format!(
        "{head}vite in {}/node_modules has no readable version; blastit dev supports vite 6, 7 and 8: {}",
        folder.display(),
        fix(folder)
    )
}

/// Lets a boot's first request be read and its loaded-file report be marked before a save: the
/// supervisor marks a view's directory a moment after the request that made the report.
fn settle() {
    sleep(Duration::from_secs(1));
}

/// `#656`: `blastit dev` refuses the project whose Vite `package` describes, at boot, before
/// `ready`: exit `1`, nothing on stdout (no banner, no boot line), and `sentence` on stderr,
/// naming the folder the install is in. No raw escape from the file reaches the terminal.
fn refused_at_boot(tag: &str, package: &str, sentence: impl Fn(&Path) -> String) {
    let project = stub_project(tag, package, None, &[]);
    let node = nodes_under_test().remove(0);
    let env = node_env(&node.path, &[("BLASTIT_MEM_HIGH_WATERMARK", "100")]);
    let output = dev_refusal(
        &project,
        &lab::Forwarded::default(),
        &env,
        Duration::from_secs(30),
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    let folder = std::fs::canonicalize(&project).expect("the project folder");
    assert_eq!(
        output.status.code(),
        Some(1),
        "the refusal exits 1:\n{stderr}"
    );
    assert!(
        output.stdout.is_empty(),
        "nothing reaches stdout before ready:\n{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(
        stderr.contains(&sentence(&folder)),
        "the refusal names the folder, the supported majors and the fix:\n{stderr}"
    );
    assert!(
        !stderr.contains('\u{1b}'),
        "no escape from package.json reaches the terminal:\n{stderr:?}"
    );
}

/// Boots `blastit dev` on a project whose only Vite is the stub `version` (`index` is its
/// `index.js`, when the case has one), sends the first `GET /` (which starts the view), and
/// waits until the boot's log holds `sentence`: the view's refusal line. A log without the
/// sentence fails with the whole log.
fn refused_by_the_view(tag: &str, version: &str, index: Option<&str>, sentence: &str) {
    let project = stub_project(tag, &package_of(version), index, &[]);
    let node = nodes_under_test().remove(0);
    let env = node_env(&node.path, &[]);
    let (boot, _first) = Boot::start_first(&project, tag, &env, &[], "/");
    boot.await_log(sentence, Duration::from_secs(30), &node.version);
}

/// A Vite older than 6 is refused at boot, before `ready`, by one sentence that names the
/// supported majors and the fix (#656).
#[test]
fn a_vite_older_than_the_supported_majors_is_refused_at_boot() {
    refused_at_boot("boot-5.4.0", &package_of("5.4.0"), |folder| {
        unsupported("blastit dev: ", "5.4.0", folder)
    });
}

/// A Vite newer than 8 is refused at boot by the same sentence (#656).
#[test]
fn a_vite_newer_than_the_supported_majors_is_refused_at_boot() {
    refused_at_boot("boot-9.0.0", &package_of("9.0.0"), |folder| {
        unsupported("blastit dev: ", "9.0.0", folder)
    });
}

/// `#656`: a Vite whose `package.json` names no version the gate can read is refused at boot by
/// its own sentence. The missing version, a `v` prefix, and an escape sequence inside the version
/// (which must never reach the terminal) are each refused.
#[test]
fn a_vite_with_no_readable_version_is_refused_at_boot() {
    const CASES: [(&str, &str); 3] = [
        (
            "boot-missing",
            r#"{"name":"vite","type":"module","exports":{".":"./index.js"}}"#,
        ),
        (
            "boot-v-prefix",
            r#"{"name":"vite","version":"v8.0.0","type":"module","exports":{".":"./index.js"}}"#,
        ),
        (
            "boot-escape",
            r#"{"name":"vite","version":"8.0.0\u001b[2J","type":"module","exports":{".":"./index.js"}}"#,
        ),
    ];
    for (tag, package) in CASES {
        refused_at_boot(tag, package, |folder| {
            no_readable_version("blastit dev: ", folder)
        });
    }
}

/// `#656`: a Vite that changes after the boot is refused by the view on its restart, with the
/// same sentence from the view's own line. The boot serves on a supported 7.0.0 stub first. Then
/// the install is rewritten to 5.4.0 and the project's `package.json`, a restart file the view
/// reports (`view.mjs`, `coldFiles`), is saved, so the view restarts and reads the new version.
#[test]
fn a_vite_changed_after_boot_is_refused_by_the_view_on_restart() {
    let extra = [("package.json", "{\"name\":\"app\",\"private\":true}\n")];
    let project = stub_project(
        "restart",
        &package_of("7.0.0"),
        Some(&stub_index("")),
        &extra,
    );
    let node = nodes_under_test().remove(0);
    let env = node_env(&node.path, &[]);
    let (boot, first) = Boot::start_first(&project, "restart", &env, &[], "/");
    assert_ne!(first.status, 502, "the 7.0.0 stub is served, not refused");
    settle();

    let folder = std::fs::canonicalize(&project).expect("the project folder");
    fs::write(
        project.join("node_modules/vite/package.json"),
        package_of("5.4.0"),
    )
    .expect("the install is now 5.4.0");
    let manifest = project.join("package.json");
    let text = fs::read_to_string(&manifest).expect("package.json");
    fs::write(&manifest, text.replace("\"app\"", "\"app-edited\"")).expect("save package.json");

    // The retired view exits on its own, and the replacement starts on the next request, so
    // each poll asks the route again until the replacement's refusal reaches the log.
    boot.await_log_while(
        &unsupported("blastit view: ", "5.4.0", &folder),
        Duration::from_secs(60),
        &node.version,
        || {
            let _ = boot.try_get("/", Duration::from_secs(5));
            sleep(Duration::from_millis(500));
        },
    );
}

/// `#656`: the gate judges only a Vite a view runs. A static-only Blastfile runs no Vite, so a
/// Vite 5.4.0 install beside it is not refused: the boot starts and serves the page.
#[test]
fn a_vite_no_view_runs_is_not_refused_at_boot() {
    let project = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("node-vite-support")
        .join("static-no-vite");
    remove_tree(&project);
    let package = package_of("5.4.0");
    write_project(
        &project,
        "static \"/\" {\n  root \"public\"\n}\n",
        &[
            ("public/index.html", "<p>static</p>\n"),
            ("node_modules/vite/package.json", package.as_str()),
        ],
    );
    let node = nodes_under_test().remove(0);
    let env = node_env(&node.path, &[]);
    let (_boot, first) = Boot::start_first(&project, "static-no-vite", &env, &[], "/");
    assert_eq!(first.status, 200, "the static page is served, not refused");
}

/// Each internal the view relies on, missing from a stub of a supported major, is refused by
/// name: `vite <version> lacks <internal>, which blastit dev relies on`, with the supported
/// set. The three versions are 6.0.0, 7.0.0 and 8.4.0-beta.2 (a prerelease of a supported major
/// passes the gate), and the list covers every internal `verifyViteInternals` and
/// `checkModuleShape` check (#613). Each of these reaching the view's line also proves the
/// boot gate let the version through (#656).
#[test]
fn a_vite_lacking_an_internal_the_view_relies_on_is_refused_by_name() {
    const CASES: [(&str, &str); 14] = [
        ("6.0.0", "moduleGraph.invalidateModule"),
        ("7.0.0", "watcher.listeners"),
        ("8.4.0-beta.2", "DevEnvironment.prototype.listen"),
        ("6.0.0", "environments.client"),
        ("7.0.0", "moduleGraph.idToModuleMap"),
        ("8.4.0-beta.2", "moduleGraph.getModulesByFile"),
        ("6.0.0", "module.file"),
        ("7.0.0", "module.importers"),
        ("8.4.0-beta.2", "pluginContainer.buildStart"),
        ("6.0.0", "middlewares"),
        ("7.0.0", "transformIndexHtml"),
        ("8.4.0-beta.2", "ssrLoadModule"),
        ("6.0.0", "config"),
        ("7.0.0", "config.server.hmr.server"),
    ];
    for (index, (version, missing)) in CASES.iter().enumerate() {
        let tag = format!("lacks-{index}");
        let sentence = format!(
            "blastit view: vite {version} lacks {missing}, which blastit dev relies on: install an official vite 6, 7 or 8 release in the project"
        );
        refused_by_the_view(&tag, version, Some(&stub_index(missing)), &sentence);
    }
}
