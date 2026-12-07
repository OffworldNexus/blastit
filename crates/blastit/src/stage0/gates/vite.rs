//! `ADR-0018` point 6 (#520): the Vite projects `blastit dev` serves from source, and the
//! one sentence it refuses such a project with when Vite cannot serve it. Production and
//! `check` never ask these questions.
//!
//! `#543`: a Blastfile's own `entrypoint vite` names its Vite project instead. The config it
//! names (or Vite's own lookup) and a root inside the Blastfile's folder are resolved by
//! [`vite_root`], and [`declared_vite_refusal`] says what keeps Vite from serving that root.

use std::path::{Path, PathBuf};

use blastit_manifest::Manifest;

use crate::config::Config;

/// Whether `blastit dev` serves this file's views through Vite with no entry. Two shapes
/// do: the file declares `entrypoint vite` (`#543`), whose root [`vite_root`] resolves, or it
/// declares views and no entrypoint, and no app, and the project has Vite (`ADR-0018` point 6,
/// #520). A build without the `node` feature never does: it has no Node view to serve them.
pub(crate) fn entryless_vite(config: &Config, manifest: &Manifest) -> bool {
    cfg!(feature = "node")
        && (manifest.vite().is_some()
            || (served_by_vite(config, manifest) && vite_project(&config.manifest_dir)))
}

/// The shape [`vite_refusal`] answers from: Vite is installed beside the `Blastfile`, and
/// the file declares views with no entry of its own and no app. Whether the project has
/// anything for Vite to serve is each caller's question, not this one's. A file that names
/// `entrypoint vite` is not this shape: its root is the one [`vite_root`] names.
fn served_by_vite(config: &Config, manifest: &Manifest) -> bool {
    vite_installed(&config.manifest_dir)
        && manifest.node().is_none()
        && manifest.php().is_none()
        && manifest.vite().is_none()
        && !manifest.routes().is_empty()
        && config.app.is_none()
        && manifest.app().is_none()
}

/// Whether the project has Vite installed beside its `Blastfile`, and something for Vite to
/// serve: a `vite.config.*`, or an `index.html` in the root, which a client app with no config
/// still has (`ADR-0018` point 6, #520). The version is the bootstrap's to check (it names the
/// version it found), so this asks only for the files.
pub(crate) fn vite_project(project: &Path) -> bool {
    vite_installed(project)
        && (project.join("index.html").is_file() || vite_config_in(project).is_some())
}

/// Whether `node_modules/vite` is installed beside the `Blastfile`, whatever else is there.
fn vite_installed(project: &Path) -> bool {
    project.join("node_modules/vite/package.json").is_file()
}

/// The `vite.config.*` file a project root holds, if any, in Vite's own lookup order.
fn vite_config_in(project: &Path) -> Option<PathBuf> {
    const CONFIGS: [&str; 6] = ["js", "mjs", "cjs", "ts", "mts", "cts"];
    CONFIGS
        .iter()
        .map(|ext| project.join(format!("vite.config.{ext}")))
        .find(|path| path.is_file())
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
/// `None` when the file declares its own `node` or `php` entry, an app, or no views, or names
/// `entrypoint vite` (that is [`declared_vite_refusal`]'s), and when the project is ready to
/// be served. Those keep the gates they always had. The head `blastit dev: ` is the caller's.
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

/// Where `blastit dev` runs a Blastfile's `entrypoint vite` from (`#543`): the folder Vite
/// runs in, and the config file it loads from there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ViteRoot {
    /// The Vite root: the config's folder, or the Blastfile's folder when no config is named.
    /// Resolved through every link, and never outside the Blastfile's folder.
    pub(crate) folder: PathBuf,
    /// The config file the Blastfile names, inside [`ViteRoot::folder`]. `None` is Vite's own
    /// lookup in the folder.
    pub(crate) config: Option<PathBuf>,
}

/// Resolves an `entrypoint vite`'s config path into the Vite root (`#543`). The path is
/// relative to the Blastfile's folder, and the folder it sits in is the root, so a config in
/// `web/` makes `web/` the root. Each refusal names the path as written.
///
/// # Errors
///
/// The config file does not exist, or its folder (after links) lies outside the Blastfile's
/// folder, or the Blastfile's own folder cannot be resolved.
pub(crate) fn vite_root(manifest_dir: &Path, written: Option<&str>) -> Result<ViteRoot, String> {
    let base = std::fs::canonicalize(manifest_dir).map_err(|err| {
        format!(
            "the Blastfile's folder {} cannot be resolved: {err}",
            manifest_dir.display()
        )
    })?;
    let Some(written) = written else {
        return Ok(ViteRoot {
            folder: base,
            config: None,
        });
    };
    let missing = || {
        format!(
            "no Vite config at {written:?}; create that file, or correct the path in entrypoint vite"
        )
    };
    // The config is judged where it really is: a link to a file out of the project is refused
    // whatever folder the link sits in, and the root is the folder the real file sits in.
    let config = std::fs::canonicalize(manifest_dir.join(written)).map_err(|_| missing())?;
    let folder = config.parent().map(Path::to_path_buf).ok_or_else(missing)?;
    if !config.starts_with(&base) {
        return Err(format!(
            "the config {written} sits in {}, outside the Blastfile's folder {}; move the config inside that folder and point entrypoint vite at it",
            folder.display(),
            base.display()
        ));
    }
    if !config.is_file() {
        return Err(missing());
    }
    Ok(ViteRoot {
        folder,
        config: Some(config),
    })
}

/// TEMPORARY (`#543`, PR A): production and `check` do not serve `entrypoint vite` yet, so a
/// declared one is refused by name before any listener binds. Slice 3 replaces this function
/// and its two call sites; nothing else depends on it.
pub(crate) fn production_vite_refusal(manifest: &Manifest) -> Option<String> {
    manifest.vite().map(|_| {
        "entrypoint vite: this blastit serves Vite only under blastit dev; run blastit dev, or name a built handler with entrypoint node \"<file>\"".to_string()
    })
}

/// The one sentence `blastit dev` refuses an `entrypoint vite` file with, when Vite cannot
/// serve its views from the root [`vite_root`] resolves (`#543`). `None` when the file declares
/// no Vite project, or when it can be served. Each sentence names the path it is about.
pub(crate) fn declared_vite_refusal(
    config: &Config,
    manifest: &Manifest,
    node_built: bool,
) -> Option<String> {
    let vite = manifest.vite()?;
    if !node_built {
        return Some(
            "entrypoint vite: this build has no Node support (built without feature \"node\"), so \
             it cannot serve a Vite project; build with the node feature"
                .to_string(),
        );
    }
    if manifest.routes().is_empty() {
        return Some(
            "entrypoint vite: no view declares a route for Vite to serve; add one, such as \
             view site \"/*\" {}"
                .to_string(),
        );
    }
    if config.app.is_some() {
        return Some(
            "BLASTIT_APP: the file runs Vite with entrypoint vite, and no app can run: unset \
             BLASTIT_APP"
                .to_string(),
        );
    }
    let root = match vite_root(&config.manifest_dir, vite.config.as_deref()) {
        Ok(root) => root,
        Err(err) => return Some(format!("entrypoint vite: {err}")),
    };
    if !vite_installed(&root.folder) {
        return Some(format!(
            "entrypoint vite: Vite is not installed in {}/node_modules; run your package manager's \
             install there, then start blastit dev again",
            root.folder.display()
        ));
    }
    if root.config.is_none() && !vite_project(&root.folder) {
        return Some(format!(
            "entrypoint vite: there is no vite.config.* or index.html in {} for Vite to serve; add \
             one, or name the config with entrypoint vite \"<config>\"",
            root.folder.display()
        ));
    }
    None
}
