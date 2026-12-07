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

use std::fs;
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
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

use node_boot::{APPS, Boot, Leg, Served, copy_tree, for_each_leg};
use views::Response;
use vite_hmr::{await_served, connected_hmr_socket, edit_until_reported};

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

/// Puts the scaffold's sources, the Blastfile and a secret `.env` into a leg's project
/// before each boot.
fn restore(app: &str, project: &Path) {
    copy_tree(&Path::new(APPS).join(app), project);
    let blastfile = project.join("Blastfile");
    fs::write(&blastfile, BLASTFILE).expect("the Blastfile");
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
    let marker = edit_until_reported(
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

/// Asserts the `Content-Type` of `reply` starts with one of `want`.
fn assert_type(reply: &Response, want: &[&str], what: &str, line: &str) {
    let got = reply.header("content-type").unwrap_or("");
    assert!(
        want.iter().any(|prefix| got.starts_with(prefix)),
        "{line}: {what} is served as {want:?}, got {got:?} (status {})",
        reply.status
    );
}
