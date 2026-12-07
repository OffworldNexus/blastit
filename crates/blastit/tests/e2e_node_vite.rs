#![allow(clippy::unwrap_used, clippy::expect_used)]
// The official Vite scaffolds run on the `node` view; a build without it has nothing to boot.
#![cfg(feature = "node")]
//! The official Vite scaffolds (`create-vite`, one per template under
//! `e2e/apps/node/vite-<template>`) under `blastit dev`, from source: no build, and no
//! server file. Issue #520: a Vite client app answered `500 handler failed` on `/`,
//! because the Node view ran Vite in `appType: 'custom'` with nothing to answer the
//! page. The projects are copied into `CARGO_TARGET_TMPDIR` and installed there with
//! `npm ci` from their committed locks, so the checkout is never written to.
//!
//! What each template's leg proves, on every Node under test, on the URL `blastit dev`
//! prints:
//!
//! * `GET /` is the scaffold's `index.html` through Vite: `200 text/html`, with
//!   `/@vite/client` and the template's own `<script type="module" src="<entry>">`;
//! * the entry module is `200` JavaScript (transformed), and `/favicon.svg` from
//!   `public/` is `200 image/svg+xml`;
//! * a path nothing serves is `404`, `text/plain`, and its body says what is missing
//!   (the request, and that no file of the project matches it), with no absolute path in it;
//! * a client-side route (`GET` with `Accept: text/html`) is the same transformed page;
//! * a file outside what is served (a `.env`, and a traversal spelling of it) is never
//!   answered with its bytes, and neither is a link into the project's dotfiles
//!   (`index.html` or `leak.html` linking `.env`); a link to a file of the project is that file;
//! * Vite's HMR socket: the `vite-hmr` upgrade is answered, `{"type":"connected"}`
//!   arrives, and after a real edit of the module the page uses, Vite's own `update` or
//!   `full-reload` naming that file arrives on the socket, and a fresh `GET` of the
//!   module shows the edit;
//! * the module graph a browser walks from the entry is `200` JavaScript throughout, and
//!   reaches Vite's optimized dependencies when the app has any.
//!
//! The Blastfile is the one [`BLASTFILE`] names: one view and no entry, so `blastit dev`
//! answers every request through Vite alone (`ADR-0018` point 6). The same Blastfile is
//! refused by production `blastit`, which serves no Vite (see the production leg below).
//!
//! `#543`: the same scaffolds under [`DECLARED_BLASTFILE`], which names `entrypoint vite` and
//! no path, must answer the same way; a config in a subfolder makes that folder the Vite root;
//! and each refusal `blastit dev` gives for an `entrypoint vite` it cannot serve is one
//! sentence on stderr, with exit 1, before anything listens.
//!
//! `#578`: an npm workspaces monorepo ([`MONOREPO`]) whose root `npm ci` hoists `vite` above the
//! member that holds the Blastfile. Both forms (the declared one and the entry-less shortcut) serve
//! the member through that hoisted install, with every check of the scaffold legs, and reach
//! `dayjs`, a dependency Vite optimizes from the same install. A `vite` above the workspace root,
//! or a `node_modules/vite` link out of it, is never used: each leg is refused by name.

use std::fs;
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::Duration;

/// The Node boots and project copies (shared with `e2e_node_dev.rs`).
#[path = "common/node_boot.rs"]
mod node_boot;
/// The loopback ports every boot here takes.
#[path = "common/ports.rs"]
mod ports;
/// The HTTP reader every leg answers through.
#[path = "common/views.rs"]
#[allow(dead_code)]
mod views;
/// Vite's HMR socket and its save-until-reported loop (shared with `e2e_node_hmr_frameworks.rs`).
#[path = "common/vite_hmr.rs"]
#[allow(dead_code)]
mod vite_hmr;
/// The RFC 6455 client the HMR socket is read through.
#[path = "common/ws_wire.rs"]
#[allow(dead_code)]
mod ws_wire;

use node_boot::{
    APPS, Boot, BootSpec, Leg, NodeUnderTest, Served, copy_tree, dev_refusal, for_each_leg, lab,
    nodes_under_test, prepared_in_folder, prepared_monorepo, prepared_served, remove_tree,
    write_project,
};
use views::Response;
use vite_hmr::{await_served, connected_hmr_socket, edit_until_reported_in};

/// The Blastfile the legs write: one view and no entry. Its entry, `server.js`, is never
/// part of a scaffold. README.md and docs/frameworks/node/index.md show this exact file.
const BLASTFILE: &str = "view site \"/*\" {\n}\n";
/// The credential the legs write into the project's `.env`. No response body may carry it.
const SECRET: &str = "vite-leg-credential-do-not-serve";
/// The links a dotfile leg makes in its project, as `(name, target)`: two pages that link
/// the `.env` file, and one that links a file of the project.
const LINKS: [(&str, &str); 3] = [
    ("index.html", ".env"),
    ("leak.html", ".env"),
    ("about.html", "package.json"),
];
/// The bound on a production refusal's run: a refusal exits at once, so this only stops a
/// boot that serves from running on.
const REFUSAL_BOUND: Duration = Duration::from_secs(60);

/// One scaffold's leg: its fixture, and the module chain a browser requests.
struct Scaffold {
    /// The fixture's directory name under `e2e/apps/node`.
    app: &'static str,
    /// The modules a browser requests, in load order, before the HMR socket opens: the
    /// first is the entry the page loads, the last is the file the leg edits (so it is
    /// in Vite's module graph when the save lands).
    chain: &'static [&'static str],
    /// The text the edit replaces, once, in the last module of `chain`.
    anchor: &'static str,
    /// What the edit puts in its place; `{n}` is the save's number, so each save is a
    /// different text and a fresh `GET` can show which one is served.
    replacement: &'static str,
    /// Whether the app imports a dependency Vite optimizes (its graph reaches `deps`).
    deps: bool,
}

const VANILLA: Scaffold = Scaffold {
    app: "vite-vanilla",
    chain: &["/src/main.js", "/src/counter.js"],
    anchor: "Count is ",
    replacement: "E2E-EDIT-{n} Count is ",
    deps: false,
};

const VANILLA_TS: Scaffold = Scaffold {
    app: "vite-vanilla-ts",
    chain: &["/src/main.ts", "/src/counter.ts"],
    anchor: "Count is ",
    replacement: "E2E-EDIT-{n} Count is ",
    deps: false,
};

const REACT: Scaffold = Scaffold {
    app: "vite-react",
    chain: &["/src/main.jsx", "/src/App.jsx"],
    anchor: "Count is {count}",
    replacement: "E2E-EDIT-{n} Count is {count}",
    deps: true,
};

const REACT_TS: Scaffold = Scaffold {
    app: "vite-react-ts",
    chain: &["/src/main.tsx", "/src/App.tsx"],
    anchor: "Count is {count}",
    replacement: "E2E-EDIT-{n} Count is {count}",
    deps: true,
};

const VUE: Scaffold = Scaffold {
    app: "vite-vue",
    chain: &["/src/main.js", "/src/App.vue"],
    anchor: "<HelloWorld />",
    replacement: "<HelloWorld />\n  <p>E2E-EDIT-{n}</p>",
    deps: true,
};

const SVELTE: Scaffold = Scaffold {
    app: "vite-svelte",
    chain: &["/src/main.js", "/src/App.svelte", "/src/lib/Counter.svelte"],
    anchor: "Count is {count}",
    replacement: "E2E-EDIT-{n} Count is {count}",
    deps: true,
};

#[test]
fn vite_vanilla_scaffold_runs_from_source_on_every_node_line() {
    serves_from_source(&VANILLA);
}

#[test]
fn vite_vanilla_ts_scaffold_runs_from_source_on_every_node_line() {
    serves_from_source(&VANILLA_TS);
}

#[test]
fn vite_react_scaffold_runs_from_source_on_every_node_line() {
    serves_from_source(&REACT);
}

#[test]
fn vite_react_ts_scaffold_runs_from_source_on_every_node_line() {
    serves_from_source(&REACT_TS);
}

#[test]
fn vite_vue_scaffold_runs_from_source_on_every_node_line() {
    serves_from_source(&VUE);
}

#[test]
fn vite_svelte_scaffold_runs_from_source_on_every_node_line() {
    serves_from_source(&SVELTE);
}

/// Boots `scaffold` under `blastit dev` on each Node under test, one boot at a time,
/// and checks the page, the modules, the public file, the `404` and the HMR edit.
fn serves_from_source(scaffold: &Scaffold) {
    let leg = Leg {
        app: scaffold.app,
        test: "scaffold",
        served: Served::FromSource,
        env: &[],
        serve: None,
    };
    for_each_leg(
        &leg,
        |project| restore(scaffold.app, project),
        |boot, line| {
            serves_the_page(boot, scaffold, line);
            let entry = scaffold.chain[0].to_owned();
            vite_hmr::walk_module_graph(boot, &[entry], scaffold.deps, line);
            serves_the_public_file_and_404(boot, line);
            serves_a_client_route_as_the_page(boot, scaffold, line);
            keeps_what_is_outside_what_is_served(boot, line);
            hmr_reports_an_edit(boot, scaffold, line);
        },
    );
}

/// The Blastfile of a `blastit dev` leg that names its Vite project (`#543`): the
/// `entrypoint vite` line with no path, so Vite's own lookup finds the config beside it.
const DECLARED_BLASTFILE: &str = "entrypoint vite\n\nview site \"/*\" {\n}\n";
/// The Blastfile of the subfolder leg (`#543`): the config is `web/vite.config.mjs`, so `web/`
/// is the Vite root, and the Blastfile's own folder is not.
const SUBFOLDER_BLASTFILE: &str =
    "entrypoint vite \"web/vite.config.mjs\"\n\nview site \"/*\" {\n}\n";
/// The config the subfolder leg writes: Vite's defaults, so the leg tests the root.
const SUBFOLDER_CONFIG: &str = "export default {};\n";
/// A `node_modules/vite/package.json` a refusal leg writes: Vite is installed, and nothing else.
const VITE_PACKAGE: &str = "{\"name\":\"vite\",\"version\":\"7.0.0\"}\n";

/// Puts the scaffold's sources, the Blastfile and a secret `.env` into a leg's project
/// before each boot.
fn restore(app: &str, project: &Path) {
    restore_with(app, project, BLASTFILE);
}

/// [`restore`] with `text` as the Blastfile.
fn restore_with(app: &str, project: &Path, text: &str) {
    copy_tree(&Path::new(APPS).join(app), project);
    let blastfile = project.join("Blastfile");
    fs::write(&blastfile, text).expect("the Blastfile");
    fs::set_permissions(&blastfile, fs::Permissions::from_mode(0o644)).expect("the Blastfile mode");
    let env = project.join(".env");
    fs::write(&env, format!("LEG_CREDENTIAL={SECRET}\n")).expect("the .env file");
    fs::set_permissions(&env, fs::Permissions::from_mode(0o644)).expect("the .env mode");
}

/// `GET /` is the scaffold's `index.html` through Vite, which loads its entry.
fn serves_the_page(boot: &Boot, scaffold: &Scaffold, line: &str) {
    let entry = scaffold.chain[0];
    let page = boot.get("/");
    assert_eq!(page.status, 200, "{line}: GET /: {}", boot.log());
    assert_type(&page, &["text/html"], "/", line);
    assert!(
        page.body.contains("/@vite/client"),
        "{line}: index.html is transformed by Vite:\n{}",
        page.body
    );
    assert!(
        page.body.contains(&format!("src=\"{entry}\"")),
        "{line}: the page loads {entry}:\n{}",
        page.body
    );

    let module = boot.get(entry);
    assert_eq!(module.status, 200, "{line}: GET {entry}: {}", boot.log());
    assert_type(
        &module,
        &["text/javascript", "application/javascript"],
        entry,
        line,
    );
}

/// A file from `public/` is served as itself, and a path nothing serves is refused with
/// a sentence that says what is missing: the request, and what Vite lacks for it.
fn serves_the_public_file_and_404(boot: &Boot, line: &str) {
    let icon = boot.get("/favicon.svg");
    assert_eq!(icon.status, 200, "{line}: GET /favicon.svg: {}", boot.log());
    assert_type(&icon, &["image/svg+xml"], "/favicon.svg", line);

    let missing = boot.get("/no/such/path.xyz");
    assert_eq!(missing.status, 404, "{line}: GET /no/such/path.xyz");
    assert_type(&missing, &["text/plain"], "/no/such/path.xyz", line);
    for want in [
        "GET /no/such/path.xyz",
        "no file in this project matches it",
    ] {
        assert!(
            missing.body.contains(want),
            "{line}: the 404 names {want:?}:\n{}",
            missing.body
        );
    }
    assert!(
        !missing.body.contains("entrypoint"),
        "{line}: the 404 names an entrypoint:\n{}",
        missing.body
    );
    assert!(
        !missing.body.contains("/home")
            && !missing.body.contains(&boot.project.display().to_string()),
        "{line}: the 404 names an absolute path:\n{}",
        missing.body
    );
}

/// A client-side route is the page: `GET` with `Accept: text/html` answers the scaffold's
/// `index.html` through Vite, the same as `GET /`.
fn serves_a_client_route_as_the_page(boot: &Boot, scaffold: &Scaffold, line: &str) {
    let route = "/some/client/route";
    let reply = boot.request("GET", route, &[("Accept", "text/html")], None);
    assert_eq!(reply.status, 200, "{line}: GET {route}: {}", boot.log());
    assert_type(&reply, &["text/html"], route, line);
    assert!(
        reply.body.contains("/@vite/client"),
        "{line}: the route's page is transformed by Vite:\n{}",
        reply.body
    );
    let entry = scaffold.chain[0];
    assert!(
        reply.body.contains(&format!("src=\"{entry}\"")),
        "{line}: the route's page loads {entry}:\n{}",
        reply.body
    );
}

/// What the project holds outside what is served is never answered with its bytes: the
/// `.env` file, asked for by name and by a traversal spelling of it.
fn keeps_what_is_outside_what_is_served(boot: &Boot, line: &str) {
    for target in ["/.env", "/%2e%2e/.env"] {
        let reply = boot.request("GET", target, &[("Accept", "text/html")], None);
        assert!(
            !reply.body.contains(SECRET),
            "{line}: GET {target} leaked the .env file:\n{}",
            reply.body
        );
        assert_ne!(reply.status, 200, "{line}: GET {target} answered 200");
    }
}

/// Removes the [`LINKS`] names from `project`, when they are there.
fn unlink_links(project: &Path) {
    for (name, _) in LINKS {
        let _ = fs::remove_file(project.join(name));
    }
}

/// A link into the project's dotfiles is no page, whatever the request names it: `/` (through
/// `index.html`) and `/leak.html` answer `404` with no secret, while `/about.html`, a link to
/// a file of the project, is that file. Each boot's copy makes the links afresh, since a copy
/// writes through a link.
#[test]
fn a_link_into_a_dotfile_is_not_a_page() {
    let leg = Leg {
        app: VANILLA.app,
        test: "dotfile-links",
        served: Served::FromSource,
        env: &[],
        serve: None,
    };
    for_each_leg(
        &leg,
        |project| {
            // Unlinked before the copy (which would write through a link) and after it
            // (which copies `index.html` back as a file).
            unlink_links(project);
            restore(VANILLA.app, project);
            unlink_links(project);
            for (name, target) in LINKS {
                std::os::unix::fs::symlink(target, project.join(name))
                    .expect("a link in the project");
            }
        },
        |boot, line| {
            let page = boot.get("/");
            assert_eq!(
                page.status,
                404,
                "{line}: GET / through index.html -> .env: {}",
                boot.log()
            );
            assert!(
                !page.body.contains(SECRET),
                "{line}: GET / leaked the .env file:\n{}",
                page.body
            );
            let leak = boot.get("/leak.html");
            assert_eq!(
                leak.status, 404,
                "{line}: GET /leak.html through leak.html -> .env"
            );
            assert!(
                !leak.body.contains(SECRET),
                "{line}: GET /leak.html leaked the .env file:\n{}",
                leak.body
            );
            let about = boot.get("/about.html");
            assert_eq!(
                about.status,
                200,
                "{line}: GET /about.html through about.html -> package.json: {}",
                boot.log()
            );
            assert_type(&about, &["text/html"], "/about.html", line);
            assert!(
                about.body.contains("\"name\""),
                "{line}: the link's file is the page:\n{}",
                about.body
            );
        },
    );
}

/// The HMR leg. The browser's modules are requested, then the socket opens and reads
/// Vite's greeting. Then the module the page uses is saved with a real change, until
/// Vite reports it, and a fresh `GET` of that module shows the saved text.
fn hmr_reports_an_edit(boot: &Boot, scaffold: &Scaffold, line: &str) {
    hmr_reports_an_edit_in(&boot.project, boot, scaffold, line);
}

/// [`hmr_reports_an_edit`] for a Vite root `root`, the folder the scaffold's modules sit under
/// (`#543`).
fn hmr_reports_an_edit_in(root: &Path, boot: &Boot, scaffold: &Scaffold, line: &str) {
    for url in scaffold.chain {
        let reply = boot.get(url);
        assert_eq!(reply.status, 200, "{line}: GET {url}: {}", boot.log());
    }
    let mut socket = connected_hmr_socket(boot, line);
    // The supervisor marks a directory a moment after the request that loaded it, and a
    // save before that is not watched yet (as `e2e_node_ws/hmr.rs` waits).
    sleep(Duration::from_secs(1));

    // The module the page uses last in the chain, so it is in Vite's graph when the save lands.
    let url = *scaffold.chain.last().expect("a module to edit");
    let marker = edit_until_reported_in(
        root,
        boot,
        &mut socket,
        url,
        scaffold.anchor,
        |n| scaffold.replacement.replace("{n}", &n.to_string()),
        line,
    );
    await_served(boot, url, &marker, line);
}

/// A Blastfile with no entry is served by Vite only where Vite is installed. A project
/// without it is refused by `blastit dev` exactly as before: no app, and nothing to serve
/// the view (`R13`).
#[cfg(feature = "python")]
#[test]
fn an_entryless_blastfile_without_vite_is_refused_by_dev() {
    let scratch = blastit_testkit::scratch::Scratch::shared(
        Path::new(env!("CARGO_TARGET_TMPDIR")),
        "node-vite",
        "entryless-without-vite",
    );
    let project = scratch.path();
    blastit_testkit::fs::create_dirs(project).expect("the project directory");
    fs::write(project.join("Blastfile"), BLASTFILE).expect("the Blastfile");
    let output = std::process::Command::new(node_boot::BINARY)
        .arg("dev")
        .arg("--port")
        .arg(ports::free_port().to_string())
        .current_dir(project)
        .env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("HOME", std::env::var_os("HOME").unwrap_or_default())
        .env("BLASTIT_MEM_HIGH_WATERMARK", "100")
        .output()
        .expect("run blastit dev");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success(),
        "dev booted a view with no app:\n{stderr}"
    );
    assert!(
        stderr.contains("BLASTIT_APP: the WSGI callable (`module:attribute`) is required"),
        "the refusal:\n{stderr}"
    );
}

/// Production `blastit` refuses the same entry-less Blastfile in the same Vite project: a
/// boot that is not `dev` serves no Vite, so nothing answers the view (`ADR-0018` point 6).
/// The boot is unprivileged, so it refuses at its capability gate before any view is made;
/// the leg proves the fail-closed outcome (a non-zero exit, a refusal on stderr, nothing
/// served, nothing listening), not the bind's own sentence, which only a uid 0 boot reaches.
#[test]
fn production_refuses_an_entryless_blastfile_in_a_vite_project() {
    let project = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("node-vite")
        .join("production-entryless");
    copy_tree(&Path::new(APPS).join(VANILLA.app), &project);
    fs::write(project.join("Blastfile"), BLASTFILE).expect("the Blastfile");
    let port = ports::free_port();
    let mut child = std::process::Command::new(node_boot::BINARY)
        .current_dir(&project)
        .env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("HOME", std::env::var_os("HOME").unwrap_or_default())
        .env("PORT", port.to_string())
        .env("BLASTIT_MEM_HIGH_WATERMARK", "100")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("run blastit");
    let collected = blastit_testkit::child::collect(&mut child, REFUSAL_BOUND);
    let stdout = String::from_utf8_lossy(&collected.stdout);
    let stderr = String::from_utf8_lossy(&collected.stderr);
    let code = collected.status.and_then(|status| status.code());
    // A refusal is written as events on stdout or as raw text on stderr, by stage: either is the refusal.
    assert!(
        code.is_some_and(|code| code != 0),
        "production served the entry-less Blastfile (exit {code:?}):\n{stdout}{stderr}"
    );
    assert!(
        !format!("{stdout}{stderr}").trim().is_empty(),
        "the refusal is written somewhere: {stdout}{stderr}"
    );
    assert!(
        !stdout.contains("\"event\":\"ready\""),
        "nothing is served: {stdout}"
    );
    assert!(
        TcpStream::connect(("127.0.0.1", port)).is_err(),
        "a refused boot left something listening on port {port}"
    );
}

/// `#543`: the scaffolds under `entrypoint vite` with no path. Each leg is the one the shortcut
/// runs (the page, the public file and the `404`, a client route, what is outside the served
/// set, and the HMR edit), on every Node under test.
#[test]
fn declared_vite_vanilla_scaffold_runs_from_source_on_every_node_line() {
    declared_serves_from_source(&VANILLA);
}

#[test]
fn declared_vite_vanilla_ts_scaffold_runs_from_source_on_every_node_line() {
    declared_serves_from_source(&VANILLA_TS);
}

#[test]
fn declared_vite_react_scaffold_runs_from_source_on_every_node_line() {
    declared_serves_from_source(&REACT);
}

#[test]
fn declared_vite_react_ts_scaffold_runs_from_source_on_every_node_line() {
    declared_serves_from_source(&REACT_TS);
}

#[test]
fn declared_vite_vue_scaffold_runs_from_source_on_every_node_line() {
    declared_serves_from_source(&VUE);
}

#[test]
fn declared_vite_svelte_scaffold_runs_from_source_on_every_node_line() {
    declared_serves_from_source(&SVELTE);
}

/// The SvelteKit scaffold's root page, which Vite serves through its SvelteKit plugin: the
/// same module the shortcut leg edits, named as `src/routes/+page.svelte`.
const SVELTEKIT_DECLARED: Scaffold = Scaffold {
    app: "sveltekit-scaffold",
    chain: &["/src/routes/+page.svelte"],
    anchor: "Welcome to SvelteKit",
    replacement: "E2E-EDIT-{n} Welcome to SvelteKit",
    deps: true,
};

/// The SvelteKit scaffold under `entrypoint vite`: `GET /` is its page through Vite, the
/// project's `.env` is never served, and the page's module shows a hot edit.
#[test]
fn declared_vite_sveltekit_scaffold_runs_from_source_on_every_node_line() {
    let app = SVELTEKIT_DECLARED.app;
    let nodes = nodes_under_test();
    let project = prepared_served(Served::FromSource, app, "declared", &nodes[0]);
    for_each_declared(
        &nodes,
        &project,
        &format!("{app}-declared"),
        |dir| restore_with(app, dir, DECLARED_BLASTFILE),
        |boot, line| {
            let page = boot.get("/");
            assert_eq!(page.status, 200, "{line}: GET /: {}", boot.log());
            assert_type(&page, &["text/html"], "/", line);
            assert!(
                page.body.contains("Welcome to SvelteKit"),
                "{line}: the page renders:\n{}",
                page.body
            );
            keeps_what_is_outside_what_is_served(boot, line);
            hmr_reports_an_edit(boot, &SVELTEKIT_DECLARED, line);
        },
    );
}

/// `entrypoint vite "web/vite.config.mjs"` makes `web/` the Vite root (`#543`): the page, the
/// public file, the `404`, what is outside the served set and the HMR edit all come from
/// `web/`, where the vanilla scaffold sits beside its config and its `.env`.
#[test]
fn declared_config_in_a_subfolder_makes_that_folder_the_vite_root() {
    let nodes = nodes_under_test();
    let project = prepared_in_folder(VANILLA.app, "web", "declared-subfolder", &nodes[0]);
    for_each_declared(
        &nodes,
        &project,
        &format!("{}-subfolder", VANILLA.app),
        restore_subfolder,
        |boot, line| {
            serves_the_page(boot, &VANILLA, line);
            serves_the_public_file_and_404(boot, line);
            keeps_what_is_outside_what_is_served(boot, line);
            hmr_reports_an_edit_in(&boot.project.join("web"), boot, &VANILLA, line);
        },
    );
}

/// Puts the subfolder leg's sources, Blastfile, config and secret `.env` into `project`.
fn restore_subfolder(project: &Path) {
    copy_tree(&Path::new(APPS).join(VANILLA.app), &project.join("web"));
    write_project(
        project,
        SUBFOLDER_BLASTFILE,
        &[
            ("web/vite.config.mjs", SUBFOLDER_CONFIG),
            ("web/.env", &format!("LEG_CREDENTIAL={SECRET}\n")),
        ],
    );
}

/// Boots the declared scaffold `project` on each Node under test, one boot at a time, and runs
/// `body` on it. `restore` puts the project back before each boot.
fn for_each_declared(
    nodes: &[NodeUnderTest],
    project: &Path,
    tag: &str,
    restore: impl Fn(&Path),
    body: impl Fn(&Boot, &str),
) {
    let spec = BootSpec {
        tag,
        env: &[],
        args: &[],
        ready: "/",
    };
    Boot::on_each_node(nodes, project, &spec, restore, |boot, node| {
        body(boot, &node.version);
    });
}

/// One declared scaffold's leg: the shortcut's checks, booted from `DECLARED_BLASTFILE`.
fn declared_serves_from_source(scaffold: &Scaffold) {
    let nodes = nodes_under_test();
    let project = prepared_served(Served::FromSource, scaffold.app, "declared", &nodes[0]);
    for_each_declared(
        &nodes,
        &project,
        &format!("{}-declared", scaffold.app),
        |dir| restore_with(scaffold.app, dir, DECLARED_BLASTFILE),
        |boot, line| {
            serves_the_page(boot, scaffold, line);
            let entry = scaffold.chain[0].to_owned();
            vite_hmr::walk_module_graph(boot, &[entry], scaffold.deps, line);
            serves_the_public_file_and_404(boot, line);
            serves_a_client_route_as_the_page(boot, scaffold, line);
            keeps_what_is_outside_what_is_served(boot, line);
            hmr_reports_an_edit(boot, scaffold, line);
        },
    );
}

/// The prefix both Vite boot lines share (`#592`): each boot writes the line that names the form
/// it booted, and never the other's.
const VITE_BOOT_LINE: &str = "blastit view: vite dev server in the view";
/// The line `entrypoint vite` boots write: the form is named, and no entry is claimed.
const DECLARED_VITE_LINE: &str =
    "blastit view: vite dev server in the view (entrypoint vite): Vite answers every request";
/// The line the entry-less shortcut boots write: Vite answers, and the view has no entry.
const SHORTCUT_VITE_LINE: &str =
    "blastit view: vite dev server in the view; no entry: Vite answers every request";

/// The view's Vite boot line in a boot's `log`: the line that names the Vite form it booted.
fn vite_boot_line(log: &str) -> &str {
    log.lines()
        .find(|line| line.contains(VITE_BOOT_LINE))
        .unwrap_or_else(|| panic!("the boot wrote no Vite boot line:\n{log}"))
}

/// `entrypoint vite` and the entry-less shortcut both run Vite in the view, and each boot's line
/// says which form booted (`#592`): the declared one names `(entrypoint vite)` and no `no entry`,
/// the shortcut says `no entry` and never `entrypoint vite`. One boot of each, on the first Node.
#[test]
fn boot_line_names_the_vite_form_that_booted() {
    let nodes = nodes_under_test();
    let project = prepared_served(Served::FromSource, VANILLA.app, "boot-line", &nodes[0]);
    Boot::on_each_node(
        &nodes[..1],
        &project,
        &BootSpec {
            tag: "boot-line-declared",
            env: &[],
            args: &[],
            ready: "/",
        },
        |dir| restore_with(VANILLA.app, dir, DECLARED_BLASTFILE),
        |boot, node| {
            let log = boot.await_log(VITE_BOOT_LINE, Duration::from_secs(30), &node.version);
            let line = vite_boot_line(&log);
            assert!(
                line.contains(DECLARED_VITE_LINE) && !line.contains("no entry"),
                "{}: the declared boot's line is {DECLARED_VITE_LINE:?}, got {line:?}:\n{log}",
                node.version
            );
        },
    );
    Boot::on_each_node(
        &nodes[..1],
        &project,
        &BootSpec {
            tag: "boot-line-shortcut",
            env: &[],
            args: &[],
            ready: "/",
        },
        |dir| restore(VANILLA.app, dir),
        |boot, node| {
            let log = boot.await_log(VITE_BOOT_LINE, Duration::from_secs(30), &node.version);
            let line = vite_boot_line(&log);
            assert!(
                line.contains(SHORTCUT_VITE_LINE) && !line.contains("entrypoint vite"),
                "{}: the shortcut boot's line is {SHORTCUT_VITE_LINE:?}, got {line:?}:\n{log}",
                node.version
            );
        },
    );
}

/// A fresh refusal project: `blastfile` and `files` (each `0644`), and nothing else.
fn refusal_project(test: &str, blastfile: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("node-vite-declared")
        .join(test);
    remove_tree(&dir);
    write_project(&dir, blastfile, files);
    dir
}

/// `blastit dev` on `project` must refuse: exit `1`, and a stderr that names `want`. The
/// refusal comes before any listener, so the run is bounded by [`REFUSAL_BOUND`].
fn assert_dev_refuses(project: &Path, settings: &[(&str, &str)], want: &str) {
    let mut env = vec![("BLASTIT_MEM_HIGH_WATERMARK", "100".to_owned())];
    env.extend(
        settings
            .iter()
            .map(|(name, value)| (*name, (*value).to_owned())),
    );
    let output = dev_refusal(project, &lab::Forwarded::default(), &env, REFUSAL_BOUND);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains(want),
        "the refusal names {want:?}:\n{stderr}"
    );
}

/// A config path whose file is missing is refused by name, as written (`#543`).
#[test]
fn declared_config_that_does_not_exist_is_refused_by_dev() {
    let project = refusal_project(
        "missing-config",
        SUBFOLDER_BLASTFILE,
        &[("web/index.html", "<p>no config</p>\n")],
    );
    assert_dev_refuses(&project, &[], "no Vite config at \"web/vite.config.mjs\"");
}

/// `entrypoint vite` with no Vite in `node_modules` is refused: the install is the fix (`#543`).
#[test]
fn declared_vite_that_is_not_installed_is_refused_by_dev() {
    let project = refusal_project(
        "not-installed",
        DECLARED_BLASTFILE,
        &[("index.html", "<p>not installed</p>\n")],
    );
    assert_dev_refuses(&project, &[], "Vite is not installed in");
}

/// Vite is installed, but the root has no `vite.config.*` and no `index.html` to serve (`#543`).
#[test]
fn declared_vite_with_no_config_or_index_is_refused_by_dev() {
    let project = refusal_project(
        "no-entry-files",
        DECLARED_BLASTFILE,
        &[("node_modules/vite/package.json", VITE_PACKAGE)],
    );
    assert_dev_refuses(&project, &[], "there is no vite.config.* or index.html");
}

/// A config folder that is a link out of the Blastfile's folder is refused: the root must stay
/// inside the project, whatever the path spells (`#543`).
#[test]
fn declared_config_in_a_folder_linked_outside_the_blastfile_is_refused_by_dev() {
    let outside = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("node-vite-declared")
        .join("outside-folder");
    remove_tree(&outside);
    blastit_testkit::fs::create_dirs(&outside).expect("the folder outside the project");
    fs::write(outside.join("vite.config.mjs"), SUBFOLDER_CONFIG).expect("the outside config");
    let project = refusal_project(
        "linked-outside",
        SUBFOLDER_BLASTFILE,
        &[("node_modules/vite/package.json", VITE_PACKAGE)],
    );
    std::os::unix::fs::symlink(&outside, project.join("web")).expect("a link out of the project");
    assert_dev_refuses(&project, &[], "outside the Blastfile's folder");
}

/// A `BLASTIT_APP` cannot run beside `entrypoint vite`, so it is refused rather than ignored
/// (`#543`).
#[test]
fn declared_vite_with_blastit_app_set_is_refused_by_dev() {
    let project = refusal_project(
        "with-app",
        DECLARED_BLASTFILE,
        &[
            ("index.html", "<p>app</p>\n"),
            ("node_modules/vite/package.json", VITE_PACKAGE),
        ],
    );
    assert_dev_refuses(
        &project,
        &[("BLASTIT_APP", "app:application")],
        "unset BLASTIT_APP",
    );
}

/// A config that is a link to a file out of the project is refused, whatever folder the link
/// sits in (`#543`): the root is the folder the real file sits in, and that must stay inside
/// the project.
#[test]
fn declared_config_that_is_a_file_linked_outside_the_blastfile_is_refused_by_dev() {
    let outside = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("node-vite-declared")
        .join("outside-file");
    remove_tree(&outside);
    blastit_testkit::fs::create_dirs(&outside).expect("the folder outside the project");
    fs::write(outside.join("vite.config.mjs"), SUBFOLDER_CONFIG).expect("the outside config");
    let project = refusal_project(
        "linked-file-outside",
        SUBFOLDER_BLASTFILE,
        &[
            ("web/index.html", "<p>linked</p>\n"),
            ("node_modules/vite/package.json", VITE_PACKAGE),
        ],
    );
    std::os::unix::fs::symlink(
        outside.join("vite.config.mjs"),
        project.join("web/vite.config.mjs"),
    )
    .expect("a link to a file out of the project");
    assert_dev_refuses(&project, &[], "outside the Blastfile's folder");
}

/// The npm workspaces monorepo (`#578`): `e2e/apps/node/vite-monorepo`, whose root
/// `package.json` names `workspaces`. `npm ci` at the root hoists `vite` (and `dayjs`) into the
/// root's `node_modules`, one folder above the member `apps/web` that holds the Blastfile.
const MONOREPO: &str = "vite-monorepo";
/// The member folder the Blastfile sits in, relative to the monorepo's root.
const MONOREPO_MEMBER: &str = "apps/web";
/// The declared form of the monorepo legs: the config is `vite.config.ts` beside the Blastfile.
const MONOREPO_DECLARED_BLASTFILE: &str =
    "entrypoint vite \"vite.config.ts\"\n\nview site \"/*\" {\n}\n";
/// The member's scaffold: its entry, the module the edit lands in, and `dayjs`, which Vite
/// optimizes from the hoisted install (`deps`).
const MONOREPO_SCAFFOLD: Scaffold = Scaffold {
    app: MONOREPO,
    chain: &["/src/main.ts", "/src/counter.ts"],
    anchor: "Monorepo count",
    replacement: "E2E-EDIT-{n} Monorepo count",
    deps: true,
};

/// Puts the member's sources, the Blastfile and a secret `.env` into `member` before each boot.
fn restore_monorepo(member: &Path, blastfile: &str) {
    copy_tree(
        &Path::new(APPS).join(MONOREPO).join(MONOREPO_MEMBER),
        member,
    );
    write_project(
        member,
        blastfile,
        &[(".env", &format!("LEG_CREDENTIAL={SECRET}\n"))],
    );
}

/// Boots the monorepo member under `blastfile` on each Node under test, and runs the scaffold
/// legs' checks on it (`#578`): the page, the entry, the module graph with `dayjs` optimized, the
/// public file and the `404`, a client route, what is outside the served set, and a hot edit.
/// Vite is the hoisted install's, one folder above the Blastfile, and `node_modules/.vite` is
/// written in the member (its nearest `package.json`).
fn monorepo_serves_from_hoisted_install(blastfile: &str, tag: &str) {
    let nodes = nodes_under_test();
    let project = prepared_monorepo(MONOREPO, MONOREPO_MEMBER, tag, &nodes[0]);
    for_each_declared(
        &nodes,
        &project,
        tag,
        |member| restore_monorepo(member, blastfile),
        |boot, line| {
            serves_the_page(boot, &MONOREPO_SCAFFOLD, line);
            let entry = MONOREPO_SCAFFOLD.chain[0].to_owned();
            vite_hmr::walk_module_graph(boot, &[entry], true, line);
            serves_the_public_file_and_404(boot, line);
            serves_a_client_route_as_the_page(boot, &MONOREPO_SCAFFOLD, line);
            keeps_what_is_outside_what_is_served(boot, line);
            hmr_reports_an_edit(boot, &MONOREPO_SCAFFOLD, line);
        },
    );
}

/// `entrypoint vite "vite.config.ts"` in the monorepo member: Vite is the hoisted install's, and
/// every check of the scaffold legs holds on every Node under test (`#578`).
#[test]
fn monorepo_declared_vite_serves_from_the_hoisted_install_on_every_node_line() {
    monorepo_serves_from_hoisted_install(MONOREPO_DECLARED_BLASTFILE, "monorepo-declared");
}

/// The entry-less two-line Blastfile in the monorepo member is served by the same hoisted Vite
/// (`#578`, the shortcut form of `#520`), on every Node under test.
#[test]
fn monorepo_shortcut_vite_serves_from_the_hoisted_install_on_every_node_line() {
    monorepo_serves_from_hoisted_install(BLASTFILE, "monorepo-shortcut");
}

/// A refusal tree for the monorepo legs (`#578`): `<base>/ws` is the workspace root (its
/// `package.json` names `workspaces`), `<base>/ws/apps/web` the member that holds `blastfile`,
/// an `index.html` and a `vite.config.ts`. Returns `<base>`; [`refusal_member`] is the member.
fn refusal_base(test: &str, blastfile: &str) -> PathBuf {
    let base = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("node-vite-monorepo")
        .join(test);
    remove_tree(&base);
    let ws = base.join("ws");
    blastit_testkit::fs::create_dirs(&ws).expect("the workspace root");
    fs::write(
        ws.join("package.json"),
        "{\"private\":true,\"workspaces\":[\"apps/*\"]}\n",
    )
    .expect("the workspace root's package.json");
    write_project(
        &refusal_member(&base),
        blastfile,
        &[
            ("index.html", "<p>member</p>\n"),
            ("vite.config.ts", "export default {};\n"),
        ],
    );
    base
}

/// The member folder of a [`refusal_base`] tree.
fn refusal_member(base: &Path) -> PathBuf {
    base.join("ws").join(MONOREPO_MEMBER)
}

/// The refusal a monorepo member gets when Vite is installed nowhere in reach (`#578`): the
/// folder searched, the workspace root the search stops at, and the install the fix names. The
/// whole sentence is pinned, the same one `blastit dev` prints.
fn not_installed_in_reach(member: &Path, ws: &Path) -> String {
    let member = fs::canonicalize(member).expect("the member folder");
    let ws = fs::canonicalize(ws).expect("the workspace root");
    format!(
        "Vite is not installed in {m}/node_modules or up to the workspace root {w}; install vite with your package manager in {w} (or in {m}), then start blastit dev again",
        m = member.display(),
        w = ws.display()
    )
}

/// `#578`: a `vite` hoisted above the workspace root is not in reach, so the shortcut's Vite
/// project is refused with the search's sentence, naming the member and the root. The install
/// above the root is never imported.
#[test]
fn monorepo_vite_above_the_workspace_root_is_refused_by_dev() {
    let base = refusal_base("above-root", BLASTFILE);
    blastit_testkit::fs::create_dirs(&base.join("node_modules/vite")).expect("a Vite install");
    fs::write(base.join("node_modules/vite/package.json"), VITE_PACKAGE).expect("the install");
    let member = refusal_member(&base);
    let ws = base.join("ws");
    assert_dev_refuses(&member, &[], &not_installed_in_reach(&member, &ws));
}

/// The declared form of [`monorepo_vite_above_the_workspace_root_is_refused_by_dev`] (`#578`):
/// `entrypoint vite` names the same member's config, and the refusal is the same search's.
#[test]
fn declared_monorepo_vite_above_the_workspace_root_is_refused_by_dev() {
    let base = refusal_base("declared-above-root", MONOREPO_DECLARED_BLASTFILE);
    blastit_testkit::fs::create_dirs(&base.join("node_modules/vite")).expect("a Vite install");
    fs::write(base.join("node_modules/vite/package.json"), VITE_PACKAGE).expect("the install");
    let member = refusal_member(&base);
    let ws = base.join("ws");
    assert_dev_refuses(
        &member,
        &[],
        &format!("entrypoint vite: {}", not_installed_in_reach(&member, &ws)),
    );
}

/// `#578`: a `node_modules/vite` in the workspace root that is a link to a folder outside the
/// root is not used. The refusal is the search's, and the outside install is never read.
#[test]
fn monorepo_vite_link_resolving_outside_the_workspace_root_is_not_used() {
    let base = refusal_base("linked-outside-root", BLASTFILE);
    let outside = base.join("outside/vite");
    blastit_testkit::fs::create_dirs(&outside).expect("a folder outside the workspace");
    fs::write(outside.join("package.json"), VITE_PACKAGE).expect("the outside install");
    let ws = base.join("ws");
    blastit_testkit::fs::create_dirs(&ws.join("node_modules")).expect("the root's node_modules");
    std::os::unix::fs::symlink(&outside, ws.join("node_modules/vite"))
        .expect("a link out of the workspace root");
    let member = refusal_member(&base);
    assert_dev_refuses(&member, &[], &not_installed_in_reach(&member, &ws));
}

/// `#578`: a monorepo member whose `vite.config.ts` sits beside its Blastfile, with Vite installed
/// nowhere in reach, is refused by the Vite sentence: the config is the marker, and the sentence
/// names the member and the workspace root (not the app sentence).
#[test]
fn monorepo_vite_config_with_no_install_is_refused_by_dev() {
    let base = refusal_base("no-install", BLASTFILE);
    let member = refusal_member(&base);
    let ws = base.join("ws");
    assert_dev_refuses(
        &member,
        &[],
        &format!(
            "a Vite config (vite.config.*) sits beside the Blastfile, but {}",
            not_installed_in_reach(&member, &ws)
        ),
    );
}

/// `#578`/`#520`: an `index.html` alone is a plain page, not a Vite project. An entry-less
/// Blastfile with no Vite installed keeps the app sentence it always had, and names no Vite.
#[cfg(feature = "python")]
#[test]
fn an_entryless_blastfile_with_only_an_index_html_keeps_the_app_refusal() {
    let scratch = blastit_testkit::scratch::Scratch::shared(
        Path::new(env!("CARGO_TARGET_TMPDIR")),
        "node-vite",
        "entryless-index-only",
    );
    let project = scratch.path();
    blastit_testkit::fs::create_dirs(project).expect("the project directory");
    fs::write(project.join("Blastfile"), BLASTFILE).expect("the Blastfile");
    fs::write(project.join("index.html"), "<p>plain page</p>\n").expect("the index.html");
    let output = std::process::Command::new(node_boot::BINARY)
        .arg("dev")
        .arg("--port")
        .arg(ports::free_port().to_string())
        .current_dir(project)
        .env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("HOME", std::env::var_os("HOME").unwrap_or_default())
        .env("BLASTIT_MEM_HIGH_WATERMARK", "100")
        .output()
        .expect("run blastit dev");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success(),
        "dev booted a view with no app:\n{stderr}"
    );
    assert!(
        stderr.contains("BLASTIT_APP: the WSGI callable (`module:attribute`) is required"),
        "the refusal:\n{stderr}"
    );
    assert!(
        !stderr.contains("Vite"),
        "an index.html alone named Vite:\n{stderr}"
    );
}

/// `#578`: production `blastit` on the monorepo member, with a hoisted Vite install present
/// above it, fails closed for the entry-less and the declared Blastfile alike. Each is refused
/// as [`production_refuses_an_entryless_blastfile_in_a_vite_project`] refuses its project: a
/// non-zero exit, a refusal written somewhere, no `ready` event, no Vite boot line, and nothing
/// listening on the requested port.
///
/// What this leg proves is only that outcome. It does not prove that production never consults
/// the hoisted install: unprivileged `blastit` refuses in `caps::detect` before the Blastfile is
/// read, so `node_view::bind` never runs here. The invariant that production never selects Vite
/// mode holds by construction instead: `node_view::bind` selects Vite mode only when
/// `dev.is_some()` (`node_view.rs`), and this leg does not exercise that branch.
#[test]
fn production_fails_closed_on_the_monorepo_member_with_a_hoisted_vite() {
    for (tag, blastfile) in [
        ("entryless", BLASTFILE),
        ("declared", MONOREPO_DECLARED_BLASTFILE),
    ] {
        let base = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join("node-vite-monorepo")
            .join(format!("production-{tag}"));
        remove_tree(&base);
        copy_tree(&Path::new(APPS).join(MONOREPO), &base);
        let member = base.join(MONOREPO_MEMBER);
        fs::write(member.join("Blastfile"), blastfile).expect("the Blastfile");
        blastit_testkit::fs::create_dirs(&base.join("node_modules/vite")).expect("a Vite install");
        fs::write(base.join("node_modules/vite/package.json"), VITE_PACKAGE).expect("the install");
        let port = ports::free_port();
        let mut child = std::process::Command::new(node_boot::BINARY)
            .current_dir(&member)
            .env_clear()
            .env("PATH", "/usr/local/bin:/usr/bin:/bin")
            .env("HOME", std::env::var_os("HOME").unwrap_or_default())
            .env("PORT", port.to_string())
            .env("BLASTIT_MEM_HIGH_WATERMARK", "100")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("run blastit");
        let collected = blastit_testkit::child::collect(&mut child, REFUSAL_BOUND);
        let stdout = String::from_utf8_lossy(&collected.stdout);
        let stderr = String::from_utf8_lossy(&collected.stderr);
        let code = collected.status.and_then(|status| status.code());
        let both = format!("{stdout}{stderr}");
        assert!(
            code.is_some_and(|code| code != 0),
            "{tag}: production served the monorepo member (exit {code:?}):\n{both}"
        );
        assert!(
            !both.trim().is_empty(),
            "{tag}: the refusal is written somewhere"
        );
        assert!(
            !stdout.contains("\"event\":\"ready\""),
            "{tag}: nothing is served: {stdout}"
        );
        assert!(
            !both.contains(VITE_BOOT_LINE),
            "{tag}: production started a Vite view:\n{both}"
        );
        assert!(
            TcpStream::connect(("127.0.0.1", port)).is_err(),
            "{tag}: a refused boot left something listening on port {port}"
        );
    }
}

/// Asserts the `Content-Type` of `reply` starts with one of `want`.
fn assert_type(reply: &Response, want: &[&str], what: &str, line: &str) {
    let got = reply.header("content-type").unwrap_or("");
    assert!(
        want.iter().any(|prefix| got.starts_with(prefix)),
        "{line}: {what} is served as {want:?}, got {got:?} (status {})",
        reply.status
    );
}
