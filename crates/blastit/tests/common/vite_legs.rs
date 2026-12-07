//! The Vite legs every scaffold runs under `blastit dev` (`#520`, `#543`, `#578`), shared by
//! `e2e_node_vite.rs` (the Vite 8 scaffolds) and `e2e_node_vite_matrix.rs` (each supported Vite
//! major): what a boot serves from a scaffold's source, and the HMR edit Vite must report.
//!
//! The checks are stated in `e2e_node_vite.rs`'s module docs: `GET /` is the template's page
//! through Vite, a public file and a `404` name what is missing, a client route is the same page,
//! what is outside the served set is never answered with its bytes, the module graph is `200`
//! JavaScript (and reaches Vite's optimized dependencies when the app has any), and an edit of the
//! module the page uses is reported by Vite and served on a fresh `GET`.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::thread::sleep;
use std::time::Duration;

use crate::node_boot::Boot;
use crate::views::Response;
use crate::vite_hmr::{
    DEADLINE, ModuleEdit, Report, await_served, connected_hmr_socket, edit_until_kind,
    walk_module_graph,
};

/// The Blastfile the legs write: one view and no entry. Its entry, `server.js`, is never
/// part of a scaffold. README.md and docs/frameworks/node/index.md show this exact file.
pub const BLASTFILE: &str = "view site \"/*\" {\n}\n";
/// The credential the legs write into the project's `.env`. No response body may carry it.
pub const SECRET: &str = "vite-leg-credential-do-not-serve";

/// One scaffold's leg: its fixture, and the module chain a browser requests.
pub struct Scaffold {
    /// The fixture's directory name under `e2e/apps/node`.
    pub app: &'static str,
    /// The modules a browser requests, in load order, before the HMR socket opens: the
    /// first is the entry the page loads, the last is the file the leg edits (so it is
    /// in Vite's module graph when the save lands).
    pub chain: &'static [&'static str],
    /// The text the edit replaces, once, in the last module of `chain`.
    pub anchor: &'static str,
    /// What the edit puts in its place; `{n}` is the save's number, so each save is a
    /// different text and a fresh `GET` can show which one is served.
    pub replacement: &'static str,
    /// Whether the app imports a dependency Vite optimizes (its graph reaches `deps`).
    pub deps: bool,
}

pub const VANILLA: Scaffold = Scaffold {
    app: "vite-vanilla",
    chain: &["/src/main.js", "/src/counter.js"],
    anchor: "Count is ",
    replacement: "E2E-EDIT-{n} Count is ",
    deps: false,
};

pub const VANILLA_TS: Scaffold = Scaffold {
    app: "vite-vanilla-ts",
    chain: &["/src/main.ts", "/src/counter.ts"],
    anchor: "Count is ",
    replacement: "E2E-EDIT-{n} Count is ",
    deps: false,
};

pub const REACT: Scaffold = Scaffold {
    app: "vite-react",
    chain: &["/src/main.jsx", "/src/App.jsx"],
    anchor: "Count is {count}",
    replacement: "E2E-EDIT-{n} Count is {count}",
    deps: true,
};

pub const REACT_TS: Scaffold = Scaffold {
    app: "vite-react-ts",
    chain: &["/src/main.tsx", "/src/App.tsx"],
    anchor: "Count is {count}",
    replacement: "E2E-EDIT-{n} Count is {count}",
    deps: true,
};

pub const VUE: Scaffold = Scaffold {
    app: "vite-vue",
    chain: &["/src/main.js", "/src/App.vue"],
    anchor: "<HelloWorld />",
    replacement: "<HelloWorld />\n  <p>E2E-EDIT-{n}</p>",
    deps: true,
};

pub const SVELTE: Scaffold = Scaffold {
    app: "vite-svelte",
    chain: &["/src/main.js", "/src/App.svelte", "/src/lib/Counter.svelte"],
    anchor: "Count is {count}",
    replacement: "E2E-EDIT-{n} Count is {count}",
    deps: true,
};

/// Writes `blastfile` and the secret `.env` into `project`, each `0644` (the pins refuse a
/// group- or other-writable entry, ADR-0018 §4).
pub fn write_leg_files(project: &Path, blastfile: &str) {
    let blastfile_path = project.join("Blastfile");
    fs::write(&blastfile_path, blastfile).expect("the Blastfile");
    fs::set_permissions(&blastfile_path, fs::Permissions::from_mode(0o644))
        .expect("the Blastfile mode");
    let env = project.join(".env");
    fs::write(&env, format!("LEG_CREDENTIAL={SECRET}\n")).expect("the .env file");
    fs::set_permissions(&env, fs::Permissions::from_mode(0o644)).expect("the .env mode");
}

/// Asserts the `Content-Type` of `reply` starts with one of `want`.
pub fn assert_type(reply: &Response, want: &[&str], what: &str, line: &str) {
    let got = reply.header("content-type").unwrap_or("");
    assert!(
        want.iter().any(|prefix| got.starts_with(prefix)),
        "{line}: {what} is served as {want:?}, got {got:?} (status {})",
        reply.status
    );
}

/// The checks of a scaffold served from source, in the order every leg runs them: the page, the
/// module graph, the public file and the `404`, a client route, what is outside the served set,
/// and the HMR edit. Returns the kind of report Vite sent for the edit.
pub fn serves_from_source_checks(
    root: &Path,
    boot: &Boot,
    scaffold: &Scaffold,
    line: &str,
) -> Report {
    serves_the_page(boot, scaffold, line);
    let entry = scaffold.chain[0].to_owned();
    walk_module_graph(boot, &[entry], scaffold.deps, line);
    serves_the_public_file_and_404(boot, line);
    serves_a_client_route_as_the_page(boot, scaffold, line);
    keeps_what_is_outside_what_is_served(boot, line);
    hmr_reports_an_edit_in(root, boot, scaffold, line)
}

/// `GET /` is the scaffold's `index.html` through Vite, which loads its entry.
pub fn serves_the_page(boot: &Boot, scaffold: &Scaffold, line: &str) {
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
pub fn serves_the_public_file_and_404(boot: &Boot, line: &str) {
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
pub fn serves_a_client_route_as_the_page(boot: &Boot, scaffold: &Scaffold, line: &str) {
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
pub fn keeps_what_is_outside_what_is_served(boot: &Boot, line: &str) {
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

/// The HMR leg. The browser's modules are requested, then the socket opens and reads
/// Vite's greeting. Then the module the page uses is saved with a real change, until
/// Vite reports it, and a fresh `GET` of that module shows the saved text. Returns the kind of
/// report Vite sent: its `update`, or its `full-reload`.
pub fn hmr_reports_an_edit(boot: &Boot, scaffold: &Scaffold, line: &str) -> Report {
    hmr_reports_an_edit_in(&boot.project, boot, scaffold, line)
}

/// [`hmr_reports_an_edit`] for a Vite root `root`, the folder the scaffold's modules sit under
/// (`#543`).
pub fn hmr_reports_an_edit_in(root: &Path, boot: &Boot, scaffold: &Scaffold, line: &str) -> Report {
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
    let edit = ModuleEdit {
        root,
        url,
        anchor: scaffold.anchor,
    };
    let (marker, kind) = edit_until_kind(
        edit,
        boot,
        &mut socket,
        |n| scaffold.replacement.replace("{n}", &n.to_string()),
        line,
    );
    await_served(boot, url, &marker, line, DEADLINE);
    kind
}
