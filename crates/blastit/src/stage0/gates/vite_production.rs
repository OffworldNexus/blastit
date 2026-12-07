//! `entrypoint vite` in production and `blastit check` (`#543`, `ADR-0018` §5, §6).
//!
//! Production never builds, never runs Vite and never runs the project's JavaScript.
//! The built output is found by convention from `package.json` and the lockfile
//! beside the Blastfile, and then the gates every other build passes check it. A
//! folder is one static mount at `/` whose `index.html` is the fallback, and its
//! freshness is [`build::check`]. A target written after the config overrides the
//! convention: a `.mjs`, `.js` or `.cjs` file is a server module, anything else a folder.
//!
//! Every path is relative to the Blastfile's folder, never the config's. The views of a
//! folder build are dropped: no process serves them, and the mount answers instead.

use std::collections::BTreeSet;
use std::path::Path;

use blastit_manifest::{Manifest, NodePolicy, StaticMount, StaticPolicy};

use super::build;
use super::vite::vite_config_in;

/// What an `entrypoint vite` is served by in production.
#[derive(Debug, PartialEq, Eq)]
enum Served {
    /// A built server module. Production serves those through `entrypoint node`.
    Server(String),
    /// A folder of built static files, one static mount at `/` with an SPA fallback.
    Folder(String),
}

/// The folder a convention build writes its static files to.
const CONVENTION_FOLDER: &str = "dist";
/// The server module a SvelteKit project with `adapter-node` writes.
const KIT_SERVER: &str = "build/handler.js";
/// The module the refusal names as the override line.
const OVERRIDE_EXAMPLE: &str = "build/server/handler.mjs";

/// Packages that mean a server framework owns the build, so the convention cannot name
/// its output. `@remix-run/*` is matched by prefix.
const SERVER_FRAMEWORKS: [&str; 12] = [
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
/// `None` when the text is not a JSON object: the convention needs a reading, not a guess.
fn declared(package: &str) -> Option<BTreeSet<String>> {
    let json: serde_json::Value = serde_json::from_str(package).ok()?;
    let mut names = BTreeSet::new();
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
            Served::Folder(target.to_owned())
        });
    }
    let Some(names) = package.and_then(declared) else {
        return Err(refusal(None, config));
    };
    if names.contains("@sveltejs/kit") && names.contains("@sveltejs/adapter-node") {
        return Ok(Served::Server(KIT_SERVER.to_owned()));
    }
    match names.iter().find(|name| is_server_framework(name.as_str())) {
        None if names.contains("vite") => Ok(Served::Folder(CONVENTION_FOLDER.to_owned())),
        framework => Err(refusal(framework.map(String::as_str), config)),
    }
}

/// The Blastfile's `entrypoint vite`, resolved for production and `blastit check`: the
/// manifest with the built output written in, so every later gate and the route table see
/// what production serves. A file without `entrypoint vite` comes back unchanged.
///
/// `dir` is the Blastfile's folder. Nothing here runs a program, reads a module or imports
/// Vite, and the build's freshness is the check the Node gate and the folder mount share.
///
/// # Errors
///
/// The refusal sentence of the first thing that keeps the output from being served.
pub(crate) fn resolve_production(dir: &Path, manifest: Manifest) -> Result<Manifest, String> {
    let Some(vite) = manifest.vite().cloned() else {
        return Ok(manifest);
    };
    let package = std::fs::read_to_string(dir.join("package.json")).ok();
    let config = config_name(dir, vite.config.as_deref());
    match plan(vite.target.as_deref(), package.as_deref(), &config)? {
        Served::Server(entry) => server(manifest, entry),
        Served::Folder(root) => folder(dir, &manifest, root),
    }
}

/// The config the refusal names: the one written, else the `vite.config.*` beside the
/// Blastfile, else `vite.config.ts`. Production never reads it.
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

/// A built server module: the file becomes the Node policy `entrypoint node "<file>"` would
/// name, so the Node gate checks it the same way (binary, pins, the freshness of the build)
/// and the views run on it. The file's routes and mounts stay as written, and the Vite
/// policy is cleared, because production never runs Vite.
fn server(manifest: Manifest, entry: String) -> Result<Manifest, String> {
    if !cfg!(feature = "node") {
        return Err(format!(
            "entrypoint vite: this build has no Node support (built without feature \"node\"), so \
             it cannot run the server {entry}; build with the node feature"
        ));
    }
    Ok(manifest
        .with_node(Some(NodePolicy { entry }))
        .with_vite(None))
}

/// A folder of built static files, served at `/` with `index.html` as the fallback. Its
/// freshness is the same check the Node gate runs on its module. A file's own `static "/"`
/// answers the same prefix, so it is refused rather than guessed between.
fn folder(dir: &Path, manifest: &Manifest, root: String) -> Result<Manifest, String> {
    if manifest.mounts().iter().any(|mount| mount.prefix == "/") {
        return Err(format!(
            "entrypoint vite: static \"/\" conflicts with the built folder {root}, which entrypoint \
             vite serves at /; remove one of them"
        ));
    }
    build::check(dir, &format!("{root}/index.html"))?;
    let mut mounts = manifest.mounts().to_vec();
    mounts.push(StaticMount {
        prefix: "/".to_owned(),
        policy: StaticPolicy {
            root,
            index: "index.html".to_owned(),
            fallback: Some("index.html".to_owned()),
            // No `immutable` directive: every answer revalidates (the type's default).
            immutable: Default::default(),
        },
    });
    Ok(without_routes(manifest).with_mounts(mounts))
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
