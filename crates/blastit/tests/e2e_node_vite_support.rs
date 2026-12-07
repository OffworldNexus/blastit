#![allow(clippy::unwrap_used, clippy::expect_used)]
// The Vite support policy is the view's, and the view is the `node` feature's.
#![cfg(feature = "node")]
//! The Vite majors `blastit dev` supports (#613): 6, 7 and 8, a prerelease of one counting.
//! The policy is enforced by the view (`view.mjs`), which starts when the first request
//! reaches it, and this suite proves two refusals by what the boot logs:
//!
//! * a Vite outside 6, 7 and 8 (5.4.0, 9.0.0) is refused with one sentence that names the
//!   supported set;
//! * a Vite of a supported major that lacks one internal the view relies on is refused by
//!   that internal's name, which also proves it got past the version gate. Each internal of
//!   the list is missing in turn, on 6.0.0, 7.0.0 or 8.4.0-beta.2. `module.file` and
//!   `module.importers` are checked after the first request that loads a module, so their
//!   stub loads one on each request, as Vite's transform does.
//!
//! Each case is a real `blastit dev` on a stub `node_modules/vite` written to disk: a
//! `package.json` naming the version, and for the internals cases an `index.js` whose
//! `createServer` returns what the view reads, minus the one internal the case names. No
//! mock trait and no listener is involved. The first `GET /` starts the view, so the boot's
//! log holds the view's refusal line.
//! `TESTING_PLAN.md`: "One command to develop".

use std::path::Path;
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

use node_boot::{Boot, node_env, nodes_under_test, remove_tree, write_project};

/// The Blastfile every case writes: one view and no entry, so Vite answers every request.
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

/// The stub's `index.js` with `missing` as the internal it lacks.
fn stub_index(missing: &str) -> String {
    STUB_INDEX.replace(MISSING_PLACEHOLDER, missing)
}

/// Boots `blastit dev` on a project whose only Vite is the stub of `version` (`index` is its
/// `index.js`, when the case has one), sends the first `GET /` (which starts the view), and
/// waits until the boot's log holds `sentence`: the view's refusal line. Returns the status of
/// that first answer. A log without the sentence fails with the whole log.
fn refused_by_the_view(tag: &str, version: &str, index: Option<&str>, sentence: &str) -> u16 {
    let project = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("node-vite-support")
        .join(tag);
    remove_tree(&project);
    let package = PACKAGE.replace("VERSION", version);
    let mut files = vec![
        ("index.html", "<p>stub</p>\n"),
        ("node_modules/vite/package.json", package.as_str()),
    ];
    if let Some(index) = index {
        files.push(("node_modules/vite/index.js", index));
    }
    write_project(&project, BLASTFILE, &files);
    let node = nodes_under_test().remove(0);
    let env = node_env(&node.path, &[]);
    let (boot, first) = Boot::start_first(&project, tag, &env, &[], "/");
    boot.await_log(sentence, Duration::from_secs(30), &node.version);
    first.status
}

/// A Vite older than 6 is refused on the view's start, and the one sentence names the
/// supported majors (#613).
#[test]
fn a_vite_older_than_the_supported_majors_is_refused() {
    let status = refused_by_the_view(
        "vite-5-4-0",
        "5.4.0",
        None,
        "blastit view: vite 5.4.0 is installed; blastit dev supports vite 6, 7 and 8: switch the project to one of them",
    );
    assert_eq!(
        status, 502,
        "the refused view answers the first request with 502"
    );
}

/// A Vite newer than 8 is refused by the same sentence (#613).
#[test]
fn a_vite_newer_than_the_supported_majors_is_refused() {
    let status = refused_by_the_view(
        "vite-9-0-0",
        "9.0.0",
        None,
        "blastit view: vite 9.0.0 is installed; blastit dev supports vite 6, 7 and 8: switch the project to one of them",
    );
    assert_eq!(
        status, 502,
        "the refused view answers the first request with 502"
    );
}

/// Each internal the view relies on, missing from a stub of a supported major, is refused by
/// name: `vite <version> lacks <internal>, which blastit dev relies on`, with the supported
/// set. The three versions are 6.0.0, 7.0.0 and 8.4.0-beta.2 (a prerelease of a supported major
/// passes the gate), and the list covers every internal `verifyViteInternals` and
/// `checkModuleShape` check (#613).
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
