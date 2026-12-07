//! `entrypoint vite` in production and `blastit check` (`#543`, `ADR-0018` §5, §6).
//!
//! Production never builds, never runs Vite and never runs the project's JavaScript.
//! The built output is found by convention from `package.json` and the lockfile
//! beside the Blastfile, and then the gates every other build passes check it. A
//! server module becomes the Node policy `entrypoint node` would name, so the Node
//! gate checks it. A folder is one static mount at `/` whose `index.html` is the
//! fallback, and its freshness is [`build::check`]. A target written after the config
//! overrides the convention: a `.mjs`, `.js` or `.cjs` file is a server module,
//! anything else a folder.
//!
//! Every path is relative to the Blastfile's folder, never the config's, and a path
//! that a link takes outside that folder is refused. A folder that would publish the
//! project itself (`.`, `node_modules`, a dotfile folder, or one holding `package.json`,
//! the Blastfile or `node_modules`) is refused before anything is read from it. The
//! views of a folder build are dropped: no process serves them, and the mount answers
//! instead, so each one comes back as a [`ManifestWarning::ViewNotServed`].

use std::fs;
use std::path::{Path, PathBuf};

use blastit_manifest::{Manifest, ManifestWarning, NodePolicy, StaticMount, StaticPolicy};

use super::build;
use super::vite::vite_config_in;

/// What an `entrypoint vite` is served by in production.
#[derive(Debug, PartialEq, Eq)]
enum Served {
    /// A built server module, checked by the Node gate as `entrypoint node "<file>"` would be.
    Server(String),
    /// A folder of built static files. `convention` is set when the folder is the default
    /// `dist`, so a missing index can name the override that would find another folder.
    Folder { root: String, convention: bool },
}

/// The folder a convention build writes its static files to.
const CONVENTION_FOLDER: &str = "dist";
/// The server module a SvelteKit project with `adapter-node` writes.
const KIT_SERVER: &str = "build/handler.js";
/// The module the refusal names as the override line.
const OVERRIDE_EXAMPLE: &str = "build/server/handler.mjs";
/// The largest `package.json` that is read: a file this size is not a package manifest.
const PACKAGE_LIMIT: u64 = 1024 * 1024;

/// Packages that mean a server framework owns the build, so the convention cannot name
/// its output. `@remix-run/*` is matched by prefix.
const SERVER_FRAMEWORKS: [&str; 13] = [
    "@sveltejs/kit",
    "react-router",
    "@react-router/node",
    "nuxt",
    "next",
    "astro",
    "@solidjs/start",
    "@tanstack/react-start",
    "express",
    "hono",
    "fastify",
    "koa",
    "nitropack",
];

fn is_server_framework(name: &str) -> bool {
    SERVER_FRAMEWORKS.contains(&name) || name.starts_with("@remix-run/")
}

fn is_server_module(path: &str) -> bool {
    [".mjs", ".js", ".cjs"]
        .iter()
        .any(|ending| path.ends_with(ending))
}

/// The package names `package.json` declares in `dependencies` and `devDependencies`.
/// `None` when the text is not valid JSON: the convention needs a reading, not a guess.
fn declared(package: &str) -> Option<std::collections::BTreeSet<String>> {
    let json: serde_json::Value = serde_json::from_str(package).ok()?;
    let mut names = std::collections::BTreeSet::new();
    for section in ["dependencies", "devDependencies"] {
        if let Some(map) = json.get(section).and_then(serde_json::Value::as_object) {
            names.extend(map.keys().cloned());
        }
    }
    Some(names)
}

/// The one sentence a convention refusal gives: what was found, and the line to add.
fn refusal(framework: Option<&str>, config: &str) -> String {
    format!(
        "entrypoint vite: cannot tell where {} builds its server; name it: entrypoint vite \
         \"{config}\" \"{OVERRIDE_EXAMPLE}\"",
        framework.unwrap_or("this project")
    )
}

/// Decides what `entrypoint vite` serves. It reads only the strings it is given.
///
/// `target` is the file's own production target. `package` is the text of `package.json`
/// when it could be read, and `config` is the name the refusal gives in its override line.
///
/// # Errors
///
/// The refusal sentence, when neither the override nor the convention names the output.
fn plan(target: Option<&str>, package: Option<&str>, config: &str) -> Result<Served, String> {
    if let Some(target) = target {
        return Ok(if is_server_module(target) {
            Served::Server(target.to_owned())
        } else {
            Served::Folder {
                root: target.to_owned(),
                convention: false,
            }
        });
    }
    let Some(names) = package.and_then(declared) else {
        return Err(refusal(None, config));
    };
    if names.contains("@sveltejs/kit") && names.contains("@sveltejs/adapter-node") {
        return Ok(Served::Server(KIT_SERVER.to_owned()));
    }
    if let Some(framework) = names.iter().find(|name| is_server_framework(name.as_str())) {
        return Err(refusal(Some(framework.as_str()), config));
    }
    if names.contains("vite") {
        return Ok(Served::Folder {
            root: CONVENTION_FOLDER.to_owned(),
            convention: true,
        });
    }
    Err(format!(
        "entrypoint vite: package.json lists no vite, so blastit has no Vite build to serve; name \
         the output: entrypoint vite \"{config}\" \"{OVERRIDE_EXAMPLE}\""
    ))
}

/// The Blastfile's `entrypoint vite`, resolved for production and `blastit check`: the
/// manifest with the built output written in, so every later gate and the route table see
/// what production serves, and the warnings the resolution raised. A file without
/// `entrypoint vite` comes back unchanged.
///
/// `dir` is the Blastfile's folder. Nothing here runs a program, reads a module or imports
/// Vite: the only files read are `package.json` (when no target is named), and the build's
/// freshness is the check the Node gate and the folder mount share.
///
/// # Errors
///
/// The refusal sentence of the first thing that keeps the output from being served.
pub(crate) fn resolve_production(
    dir: &Path,
    manifest: Manifest,
) -> Result<(Manifest, Vec<ManifestWarning>), String> {
    let Some(vite) = manifest.vite().cloned() else {
        return Ok((manifest, Vec::new()));
    };
    let config = config_name(dir, vite.config.as_deref());
    let package = if vite.target.is_some() {
        None
    } else {
        read_package(dir)?
    };
    match plan(vite.target.as_deref(), package.as_deref(), &config)? {
        Served::Server(entry) => server(dir, manifest, entry),
        Served::Folder { root, convention } => folder(dir, manifest, &root, convention, &config),
    }
}

/// The config the refusal names: the one written, else the first `vite.config.*` beside the
/// Blastfile in Vite's own lookup order, else `vite.config.ts`. Production never reads it.
fn config_name(dir: &Path, written: Option<&str>) -> String {
    if let Some(written) = written {
        return written.to_owned();
    }
    vite_config_in(dir)
        .and_then(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "vite.config.ts".to_owned())
}

/// `package.json` as text, when the file is there. Only a regular file no larger than
/// [`PACKAGE_LIMIT`] is read; a link or a folder, or a file over the limit, is refused by name.
fn read_package(dir: &Path) -> Result<Option<String>, String> {
    let path = dir.join("package.json");
    let meta = match fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(format!(
                "entrypoint vite: package.json cannot be read: {error}"
            ));
        }
    };
    if !meta.is_file() {
        return Err(
            "entrypoint vite: package.json is not a regular file; replace it with the file"
                .to_owned(),
        );
    }
    if meta.len() > PACKAGE_LIMIT {
        return Err(
            "entrypoint vite: package.json is larger than 1 MiB; a file this size is not a package \
             manifest, so check it"
                .to_owned(),
        );
    }
    fs::read_to_string(&path)
        .map(Some)
        .map_err(|error| format!("entrypoint vite: package.json cannot be read: {error}"))
}

/// The canonical path of `rel` when it exists, `None` when it does not (the build check names
/// a missing file, so nothing is refused for one). A path a link takes outside the Blastfile's
/// folder is refused, as `vite_root` refuses a config outside it.
fn canonical_inside(dir: &Path, rel: &str) -> Result<Option<PathBuf>, String> {
    let Ok(target) = fs::canonicalize(dir.join(rel)) else {
        return Ok(None);
    };
    let base = fs::canonicalize(dir)
        .map_err(|error| format!("the Blastfile's folder cannot be resolved: {error}"))?;
    if target.starts_with(&base) {
        Ok(Some(target))
    } else {
        Err(format!(
            "entrypoint vite: {rel} links outside the Blastfile's folder; the built output must be \
             inside it"
        ))
    }
}

/// The name-based refusal for a folder that would publish the project: the Blastfile's own
/// folder, a `node_modules`, or a dotfile folder (`.secrets`, `.git`). It is checked before
/// the folder is looked at, so the refusal reads nothing from it.
fn denied_name(root: &str) -> Option<&'static str> {
    let trimmed = root
        .strip_prefix("./")
        .unwrap_or(root)
        .trim_end_matches('/');
    if trimmed.is_empty() || trimmed == "." {
        return Some("the Blastfile's own folder, with its sources and package.json");
    }
    trimmed.split('/').find_map(|segment| match segment {
        "node_modules" => Some("node_modules, with every installed package"),
        segment if segment.starts_with('.') => Some("a dotfile folder"),
        _ => None,
    })
}

/// The refusal for a folder that holds, or contains, the project's own files.
fn publishing(root: &str, what: &str) -> String {
    format!(
        "entrypoint vite: \"{root}\" would publish {what}; name the folder your build writes, \
         such as \"dist\""
    )
}

/// What a resolved folder would publish from the project, when it holds the project's files
/// or is the project's own folder. `None` when it publishes nothing of the project's.
fn exposure(base: &Path, root: &Path) -> Option<&'static str> {
    if base.starts_with(root) {
        return Some("the Blastfile's own folder, with its sources and package.json");
    }
    ["package.json", "Blastfile", "node_modules"]
        .iter()
        .find(|name| root.join(name).exists())
        .map(|name| match *name {
            "package.json" => "its package.json",
            "Blastfile" => "its Blastfile",
            _ => "its node_modules",
        })
}

/// A server module: the file becomes the Node policy `entrypoint node "<file>"` would name, so
/// the Node gate checks it the same way (binary, pins, the freshness of the build) and the
/// views run on it. The file's routes and mounts stay as written, and the Vite policy is
/// cleared, because production never runs Vite.
fn server(
    dir: &Path,
    manifest: Manifest,
    entry: String,
) -> Result<(Manifest, Vec<ManifestWarning>), String> {
    if !cfg!(feature = "node") {
        return Err(format!(
            "entrypoint vite: this build has no Node support (built without feature \"node\"), so \
             it cannot run the server {entry}; build with the node feature"
        ));
    }
    canonical_inside(dir, &entry)?;
    let manifest = manifest
        .with_node(Some(NodePolicy { entry }))
        .with_vite(None);
    Ok((manifest, Vec::new()))
}

/// A folder of built static files, served at `/` with `index.html` as the fallback. Its
/// freshness is the same check the Node gate runs on its module. A file's own `static "/"`
/// answers the same prefix, so it is refused rather than guessed between.
fn folder(
    dir: &Path,
    manifest: Manifest,
    root: &str,
    convention: bool,
    config: &str,
) -> Result<(Manifest, Vec<ManifestWarning>), String> {
    if let Some(what) = denied_name(root) {
        return Err(publishing(root, what));
    }
    if let Some(root_path) = canonical_inside(dir, root)? {
        let base = fs::canonicalize(dir)
            .map_err(|error| format!("the Blastfile's folder cannot be resolved: {error}"))?;
        if let Some(what) = exposure(&base, &root_path) {
            return Err(publishing(root, what));
        }
    }
    if manifest.mounts().iter().any(|mount| mount.prefix == "/") {
        return Err(format!(
            "entrypoint vite: static \"/\" conflicts with the built folder {root}, which entrypoint \
             vite serves at /; remove one of them"
        ));
    }
    let index = format!("{root}/index.html");
    build::check(dir, &index).map_err(|message| {
        if convention && !dir.join(&index).is_file() {
            format!(
                "{message}; if your build writes elsewhere, name its folder: entrypoint vite \
                 \"{config}\" \"<folder>\""
            )
        } else {
            message
        }
    })?;
    let mut mounts = manifest.mounts().to_vec();
    mounts.push(StaticMount {
        prefix: "/".to_owned(),
        policy: StaticPolicy {
            root: root.to_owned(),
            index: "index.html".to_owned(),
            fallback: Some("index.html".to_owned()),
            // No `immutable` directive: every answer revalidates (the type's default).
            immutable: Default::default(),
        },
    });
    let warnings = manifest
        .routes()
        .iter()
        .map(|route| ManifestWarning::ViewNotServed {
            view: route.name().to_owned(),
            folder: root.to_owned(),
        })
        .collect();
    Ok((without_routes(&manifest).with_mounts(mounts), warnings))
}

/// The file's identity, groups and proxies, with no route, executor or mount. Its views
/// are dropped by a folder build, and every field a route would need goes with them.
fn without_routes(manifest: &Manifest) -> Manifest {
    Manifest::from_parts(
        manifest.version(),
        manifest.global_groups().to_vec(),
        manifest.proxies().clone(),
        manifest.groups().clone(),
        Vec::new(),
    )
    .with_name(manifest.name().map(str::to_owned))
    .with_app(manifest.app().map(str::to_owned))
    .with_preload(manifest.preload().to_vec())
}
