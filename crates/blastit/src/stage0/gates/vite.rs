//! `ADR-0018` point 6 (#520): the Vite projects `blastit dev` serves from source, and the
//! one sentence it refuses such a project with when Vite cannot serve it. Production and
//! `check` never ask these questions.

use std::path::Path;

use blastit_manifest::Manifest;

use crate::config::Config;

/// Whether `blastit dev` serves this file's views through Vite with no entry: `ADR-0018`
/// point 6, #520. The file declares views and no `entrypoint` (Node, PHP or Python), and no
/// app (the Blastfile's `app` or `BLASTIT_APP`), and the project has Vite. A build without the
/// `node` feature never does: it has no Node view to serve them.
pub(crate) fn entryless_vite(config: &Config, manifest: &Manifest) -> bool {
    cfg!(feature = "node") && served_by_vite(config, manifest) && vite_project(&config.manifest_dir)
}

/// The shape both [`entryless_vite`] and [`vite_refusal`] answer from: Vite is installed beside
/// the `Blastfile`, and the file declares views with no entry of its own and no app. Whether the
/// project has anything for Vite to serve is each caller's question, not this one's.
fn served_by_vite(config: &Config, manifest: &Manifest) -> bool {
    vite_installed(&config.manifest_dir)
        && manifest.node().is_none()
        && manifest.php().is_none()
        && !manifest.routes().is_empty()
        && config.app.is_none()
        && manifest.app().is_none()
}

/// Whether the project has Vite installed beside its `Blastfile`, and something for Vite to
/// serve: a `vite.config.*`, or an `index.html` in the root, which a client app with no config
/// still has (`ADR-0018` point 6, #520). The version is the bootstrap's to check (it names the
/// version it found), so this asks only for the files.
pub(crate) fn vite_project(project: &Path) -> bool {
    const CONFIGS: [&str; 6] = ["js", "mjs", "cjs", "ts", "mts", "cts"];
    vite_installed(project)
        && (project.join("index.html").is_file()
            || CONFIGS
                .iter()
                .any(|ext| project.join(format!("vite.config.{ext}")).is_file()))
}

/// Whether `node_modules/vite` is installed beside the `Blastfile`, whatever else is there.
fn vite_installed(project: &Path) -> bool {
    project.join("node_modules/vite/package.json").is_file()
}

/// `#520` follow-up: the sentence `blastit dev` refuses a Vite project with, when Vite is
/// installed beside the `Blastfile` and the file has no entry of its own and no app. Such a
/// project is a client app that Vite serves, so no refusal may talk about Python, `BLASTIT_APP`
/// or WSGI for it. Two things can be missing, and each sentence names what was found:
///
/// * this build has no `node` feature (`node_built` is `false`), so it cannot serve Vite at all;
/// * this is a `node` build, and the project has neither a `vite.config.*` nor an `index.html`
///   for Vite to serve.
///
/// `None` when the file declares its own `node` or `php` entry, an app, or no views, or needs
/// no Vite (its mounts answer every request), and when the project is ready to be served. Those
/// keep the gates they always had. The head `blastit dev: ` is the caller's to print.
pub(crate) fn vite_refusal(
    config: &Config,
    manifest: &Manifest,
    node_built: bool,
) -> Option<String> {
    if !served_by_vite(config, manifest) {
        return None;
    }
    let project = config.manifest_dir.as_path();
    if !node_built {
        return Some(
            "found Vite in node_modules beside the Blastfile, but this build has no Node support \
             (built without feature \"node\"), so it cannot serve a Vite project; build with the \
             node feature"
                .to_string(),
        );
    }
    if vite_project(project) {
        return None;
    }
    Some(
        "found Vite in node_modules beside the Blastfile, but there is no vite.config.* or \
         index.html for it to serve; add a vite.config.js (or an index.html), or name a server \
         file with entrypoint node \"<file>\""
            .to_string(),
    )
}
