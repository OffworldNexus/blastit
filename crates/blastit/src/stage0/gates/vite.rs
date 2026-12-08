//! `ADR-0018` point 6 (#520): the Vite projects `blastit dev` serves from source, and the
//! one sentence it refuses such a project with when Vite cannot serve it. Production and
//! `check` never ask these questions.
//!
//! `#543`: a Blastfile's own `entrypoint vite` names its Vite project instead. The config it
//! names (or Vite's own lookup) and a root inside the Blastfile's folder are resolved by
//! [`vite_root`], and [`declared_vite_refusal`] says what keeps Vite from serving that root.
//!
//! `#578`: Vite is looked for from the Blastfile's folder up to the workspace root
//! ([`vite_install`]), so the install an npm, pnpm or yarn workspace hoists serves its members.

use std::io::Read;
use std::path::{Path, PathBuf};

use blastit_manifest::Manifest;

use crate::config::Config;

/// The files that mark a folder as a workspace root (`#578`), beside a `package.json` that
/// declares `workspaces`: a package manager's lock file, or pnpm's workspace file.
const BOUNDARY_FILES: [&str; 7] = [
    "package-lock.json",
    "npm-shrinkwrap.json",
    "pnpm-lock.yaml",
    "pnpm-workspace.yaml",
    "yarn.lock",
    "bun.lock",
    "bun.lockb",
];

/// Whether `blastit dev` serves this file's views through Vite with no entry. Two shapes
/// do: the file declares `entrypoint vite` (`#543`), whose root [`vite_root`] resolves, or it
/// declares views and no entrypoint, and no app, and the project has Vite (`ADR-0018` point 6,
/// #520). A build without the `node` feature never does: it has no Node view to serve them.
pub(crate) fn entryless_vite(config: &Config, manifest: &Manifest) -> bool {
    cfg!(feature = "node")
        && (manifest.vite().is_some()
            || (served_by_vite(config, manifest) && vite_project(&config.manifest_dir)))
}

/// The shape [`vite_refusal`] answers from: the file declares views with no entry of its own
/// and no app. Whether Vite is reachable, and whether the project has anything for it to
/// serve, are each caller's question. A file that names `entrypoint vite` is not this shape.
fn served_shape(config: &Config, manifest: &Manifest) -> bool {
    manifest.node().is_none()
        && manifest.php().is_none()
        && manifest.vite().is_none()
        && !manifest.routes().is_empty()
        && config.app.is_none()
        && manifest.app().is_none()
}

/// Whether Vite serves this file's views with no entry: the shape, and a Vite install that
/// [`vite_install`] finds from the Blastfile's folder (`#578`).
fn served_by_vite(config: &Config, manifest: &Manifest) -> bool {
    served_shape(config, manifest) && vite_install(&config.manifest_dir).is_some()
}

/// Whether `blastit dev` can serve `project` with Vite: a Vite install [`vite_install`] finds
/// from it, and something for Vite to serve in its own folder, a `vite.config.*` or an
/// `index.html`, which a client app with no config still has (`ADR-0018` point 6, #520). The
/// version is the bootstrap's to check (it names the version it found), so this asks only for
/// the install and the files.
pub(crate) fn vite_project(project: &Path) -> bool {
    vite_install(project).is_some() && vite_files(project)
}

/// Whether the project's own folder has something for Vite to serve: an `index.html`, or a
/// `vite.config.*`.
fn vite_files(project: &Path) -> bool {
    project.join("index.html").is_file() || vite_config_in(project).is_some()
}

/// The folder whose `node_modules/vite` serves a project at `start` (`#578`): `start` itself,
/// then each folder up to the workspace root, nearest first. The workspace root is the first
/// folder from `start` upward that holds a boundary ([`is_boundary`]). With none up to `/`, only
/// `start` is searched, so the search is never unbounded, and an install above the root is never
/// reached. A hit above `start` must resolve, through every link, inside the root, so a link out
/// of the workspace is not used. `start`'s own install is taken as it is, even through a link out
/// of its folder. A member with its own lock file (or a `workspaces` declaration) is a boundary
/// itself, so its search stops at itself and never reaches the root's install.
///
/// `start` is resolved first, so a `..` or a link in its spelling is judged where it really is.
pub(crate) fn vite_install(start: &Path) -> Option<PathBuf> {
    let start = std::fs::canonicalize(start).ok()?;
    let bound = search_bound(&start);
    let mut folder = start.as_path();
    loop {
        if installed_in(folder, &start, &bound) {
            return Some(folder.to_path_buf());
        }
        if folder == bound {
            return None;
        }
        folder = folder.parent()?;
    }
}

/// Whether `folder` holds the install that serves `start`: a `node_modules/vite` with a
/// `package.json`, and, above `start`, one that resolves inside `bound` (the workspace root).
fn installed_in(folder: &Path, start: &Path, bound: &Path) -> bool {
    let vite = folder.join("node_modules/vite");
    if !vite.join("package.json").is_file() {
        return false;
    }
    folder == start || std::fs::canonicalize(&vite).is_ok_and(|real| real.starts_with(bound))
}

/// The folder a search from `start` stops at: the first folder from `start` upward that
/// [`is_boundary`], or `start` itself when none up to `/` is one.
fn search_bound(start: &Path) -> PathBuf {
    start
        .ancestors()
        .find(|dir| is_boundary(dir))
        .unwrap_or(start)
        .to_path_buf()
}

/// Whether `dir` is a workspace root: a lock file, a pnpm workspace file, or a `package.json`
/// that declares `workspaces` (`#578`). Only real files count: a link is never a marker.
fn is_boundary(dir: &Path) -> bool {
    BOUNDARY_FILES
        .iter()
        .any(|name| is_real_file(&dir.join(name)))
        || declares_workspaces(&dir.join("package.json"))
}

/// Whether `path` is a regular file, judged without following a link.
fn is_real_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_file())
}

/// The most of a `package.json` read to look for `workspaces`: a workspace manifest is small, so
/// a larger file is not read as one.
const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;

/// Whether the `package.json` at `manifest` is a real file, JSON, with a `workspaces` member that
/// is not `null`. An unreadable, oversized or unparseable file declares none.
fn declares_workspaces(manifest: &Path) -> bool {
    is_real_file(manifest)
        && read_package_json(manifest)
            .and_then(|value| value.get("workspaces").cloned())
            .is_some_and(|workspaces| !workspaces.is_null())
}

/// The JSON of the `package.json` at `path`, read through a link if there is one, at most
/// [`MAX_MANIFEST_BYTES`] of it (`#656`: the version gate reads the install's file the same way).
/// `None` when it cannot be read, is oversized, or does not parse.
pub(super) fn read_package_json(path: &Path) -> Option<serde_json::Value> {
    let mut text = String::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(MAX_MANIFEST_BYTES).read_to_string(&mut text))
        .ok()?;
    serde_json::from_str(&text).ok()
}

/// The `vite.config.*` file a project root holds, if any, in Vite's own lookup order.
pub(super) fn vite_config_in(project: &Path) -> Option<PathBuf> {
    const CONFIGS: [&str; 6] = ["js", "mjs", "ts", "cjs", "mts", "cts"];
    CONFIGS
        .iter()
        .map(|ext| project.join(format!("vite.config.{ext}")))
        .find(|path| path.is_file())
}

/// What a search that finds no Vite says (`#578`): the folder it looked in, and, when a workspace
/// root above it stopped the search, that root too. The fix is the install, run where the package
/// manager runs it. Shared by every refusal that names a missing Vite, so the sentence exists once.
pub(crate) fn not_installed(start: &Path) -> String {
    let start = std::fs::canonicalize(start).unwrap_or_else(|_| start.to_path_buf());
    let bound = search_bound(&start);
    if bound == start {
        return format!(
            "Vite is not installed in {}/node_modules; run your package manager's install there, then start blastit dev again",
            start.display()
        );
    }
    format!(
        "Vite is not installed in {}/node_modules or up to the workspace root {}; install vite with your package manager in {} (or in {}), then start blastit dev again",
        start.display(),
        bound.display(),
        bound.display(),
        start.display()
    )
}

/// `#520` follow-up: the sentence `blastit dev` refuses a Vite project with, when the file has no
/// entry of its own and no app, and Vite is either not reachable or cannot serve the project.
/// Such a project is a client app that Vite serves, so no refusal may talk about Python,
/// `BLASTIT_APP` or WSGI for it. Each sentence names what was found and where:
///
/// * a `vite.config.*` sits beside the Blastfile, no Vite is reachable from it, and this is a
///   `node` build: [`not_installed`] names the folder and the root (`#578`). An `index.html`
///   alone is a plain page, not a Vite project, so it does not count here;
/// * this build has no `node` feature (`node_built` is `false`), so it cannot serve Vite at all;
/// * this is a `node` build, and the project has neither a `vite.config.*` nor an `index.html`
///   for Vite to serve.
///
/// `None` when the file declares its own `node` or `php` entry, an app, or no views, or names
/// `entrypoint vite` (that is [`declared_vite_refusal`]'s), when no Vite is reachable and the
/// project has no `vite.config.*` (the file keeps the gates it always had, so an `index.html`
/// alone still gets the app sentence), and when the project is ready to be served. The head
/// `blastit dev: ` is the caller's.
pub(crate) fn vite_refusal(
    config: &Config,
    manifest: &Manifest,
    node_built: bool,
) -> Option<String> {
    if !served_shape(config, manifest) {
        return None;
    }
    let project = config.manifest_dir.as_path();
    let Some(install) = vite_install(project) else {
        return (node_built && vite_config_in(project).is_some()).then(|| {
            format!(
                "a Vite config (vite.config.*) sits beside the Blastfile, but {}",
                not_installed(project)
            )
        });
    };
    if !node_built {
        return Some(format!(
            "{}, but this build has no Node support (built without feature \"node\"), so it cannot \
             serve a Vite project; build with the node feature",
            found_where(project, &install)
        ));
    }
    if vite_files(project) {
        return None;
    }
    Some(format!(
        "{}, but there is no vite.config.* or index.html for it to serve; add a vite.config.js (or \
         an index.html), or name a server file with entrypoint node \"<file>\"",
        found_where(project, &install)
    ))
}

/// What a refusal calls the install it found (`#578`): beside the Blastfile, as it always was,
/// or the folder it is in when a workspace root hoists it above the Blastfile.
fn found_where(project: &Path, install: &Path) -> String {
    let beside = std::fs::canonicalize(project).is_ok_and(|folder| folder == install);
    if beside {
        "found Vite in node_modules beside the Blastfile".to_owned()
    } else {
        format!("found Vite in {}/node_modules", install.display())
    }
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
    if vite_install(&root.folder).is_none() {
        return Some(format!("entrypoint vite: {}", not_installed(&root.folder)));
    }
    if root.config.is_none() && !vite_files(&root.folder) {
        return Some(format!(
            "entrypoint vite: there is no vite.config.* or index.html in {} for Vite to serve; add \
             one, or name the config with entrypoint vite \"<config>\"",
            root.folder.display()
        ));
    }
    None
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::{Path, PathBuf};

    use blastit_testkit::scratch::Scratch;

    use super::{is_boundary, vite_install};

    /// A scratch directory under the workspace's `target/`: removed when the case passes,
    /// kept for evidence when it fails (ADR-0019).
    fn new_scratch(tag: &str) -> Scratch {
        Scratch::shared(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp"),
            "node-vite-search",
            tag,
        )
    }

    /// A `node_modules/vite/package.json` installed in `folder`.
    fn install(folder: &Path) {
        let dir = folder.join("node_modules/vite");
        blastit_testkit::fs::create_dirs(&dir).expect("the install folder");
        fs::write(
            dir.join("package.json"),
            "{\"name\":\"vite\",\"version\":\"7.0.0\"}\n",
        )
        .expect("the vite package");
    }

    /// A npm workspace root at `root`, whose `package.json` names `workspaces`, and its member
    /// `apps/web`, which is returned.
    fn workspace(root: &Path) -> PathBuf {
        let member = root.join("apps/web");
        blastit_testkit::fs::create_dirs(&member).expect("the member folder");
        fs::write(
            root.join("package.json"),
            "{\"private\":true,\"workspaces\":[\"apps/*\"]}\n",
        )
        .expect("the workspace root's package.json");
        member
    }

    /// The canonical form of `path`, which the search reports.
    fn canonical(path: &Path) -> PathBuf {
        fs::canonicalize(path).expect("a path that exists")
    }

    #[test]
    fn the_nearest_install_wins_and_the_member_keeps_its_own() {
        let scratch = new_scratch("nearest");
        let root = scratch.path().join("ws");
        let member = workspace(&root);
        install(&root);
        install(&member);
        assert_eq!(vite_install(&member), Some(canonical(&member)));
    }

    /// A pnpm layout: the root's `node_modules/vite` links to its store inside the root, which is
    /// inside the bound and is used.
    #[test]
    fn a_link_inside_the_workspace_root_is_used() {
        let scratch = new_scratch("link-in");
        let root = scratch.path().join("ws");
        let member = workspace(&root);
        let store = root.join("node_modules/.pnpm/vite/node_modules/vite");
        blastit_testkit::fs::create_dirs(&store).expect("the store");
        fs::write(store.join("package.json"), "{\"version\":\"7.0.0\"}\n").expect("the package");
        symlink(
            ".pnpm/vite/node_modules/vite",
            root.join("node_modules/vite"),
        )
        .expect("the root's link");
        assert_eq!(vite_install(&member), Some(canonical(&root)));
    }

    /// `#578`: a `..` in the folder the search starts from is resolved before the search, so the
    /// member is reached through `apps/web/../web`.
    #[test]
    fn a_dot_dot_in_the_start_is_resolved_before_the_search() {
        let scratch = new_scratch("dot-dot");
        let root = scratch.path().join("ws");
        let member = workspace(&root);
        install(&root);
        assert_eq!(
            vite_install(&member.join("..").join("web")),
            Some(canonical(&root))
        );
    }

    /// `#578`: `"workspaces": null` declares no workspace, so its folder is no boundary. The
    /// positive control is the same folder declaring workspaces, which is one.
    #[test]
    fn a_null_workspaces_declaration_is_no_boundary() {
        let scratch = new_scratch("null-workspaces");
        let root = scratch.path().join("ws");
        workspace(&root);
        assert!(is_boundary(&root), "a declared workspace is a boundary");
        fs::write(
            root.join("package.json"),
            "{\"private\":true,\"workspaces\":null}\n",
        )
        .expect("the root's package.json");
        assert!(!is_boundary(&root));
    }

    /// `#578`: a lock file that is a link is not a workspace marker, so the folder it sits in is
    /// no boundary by it.
    #[test]
    fn a_linked_lock_file_is_no_boundary() {
        let scratch = new_scratch("link-marker");
        let root = scratch.path().join("ws");
        blastit_testkit::fs::create_dirs(&root).expect("the root folder");
        fs::write(scratch.path().join("elsewhere.lock"), "").expect("the lock file's target");
        symlink(
            scratch.path().join("elsewhere.lock"),
            root.join("package-lock.json"),
        )
        .expect("a linked lock file");
        assert!(!is_boundary(&root));
    }
}
