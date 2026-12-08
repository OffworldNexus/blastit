#![allow(clippy::unwrap_used, clippy::expect_used)]
// The framework legs drive the `node` view; a build without it has nothing to boot.
#![cfg(feature = "node")]
//! SvelteKit and React Router under `blastit dev`, from source (`ADR-0018` point 6), with
//! the edit a developer makes while the page is open: no build, and a Blastfile with no
//! entrypoint, so Vite answers every request.
//!
//! What each framework's leg proves, on every Node under test, on the URL `blastit dev`
//! prints:
//!
//! * `GET /` is the app's page, `200 text/html`, and its real text is in the
//!   server-rendered html;
//! * for an app that says so, a path it does not have is `404`;
//! * the page's client module is `200` JavaScript through Vite, and the module graph a
//!   browser walks from the page (its module scripts, for React Router) is `200` JavaScript
//!   throughout and reaches Vite's optimized dependencies;
//! * Vite's HMR socket (`vite-hmr`) answers `connected`, and a real save of one source
//!   file of the app is reported by Vite's own `update` or `full-reload` naming that
//!   file;
//! * the next `GET /` shows the saved text.
//!
//! Neither leg runs `npm run build`, and no `build/` directory exists when the view boots.
//! The projects are copies under `CARGO_TARGET_TMPDIR`; the edited file is put back
//! after each boot, so the checkout is never written to.

use std::fs;
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::Duration;

/// The Node boots and project copies (shared with `e2e_node_dev.rs`).
#[path = "common/node_boot.rs"]
mod node_boot;
/// The loopback ports every boot here takes.
#[path = "common/ports.rs"]
#[allow(dead_code)]
mod ports;
/// The HTTP reader every leg answers through.
#[path = "common/views.rs"]
#[allow(dead_code)]
mod views;
/// Vite's HMR socket and its save-until-reported loop (shared with `e2e_node_vite.rs`).
#[path = "common/vite_hmr.rs"]
#[allow(dead_code)]
mod vite_hmr;
/// The RFC 6455 client the HMR socket is read through.
#[path = "common/ws_wire.rs"]
#[allow(dead_code)]
mod ws_wire;

use node_boot::{APPS, Boot, Leg, Served, for_each_leg};
use vite_hmr::{DEADLINE, await_served, connected_hmr_socket, edit_until_reported};

/// One framework's app, the page it renders, and the edit its leg makes.
struct Framework {
    /// The app's directory name under `e2e/apps/node`.
    app: &'static str,
    /// The directory the app's sources are restored from, under `e2e/apps/node`.
    origin: &'static str,
    /// The text `GET /` renders on the server.
    page_text: &'static str,
    /// The page's client module, which `GET` answers through Vite.
    page_module: &'static str,
    /// The source file a save edits, in URL form under the project root.
    source: &'static str,
    /// The text a save replaces, once, in `source`.
    anchor: &'static str,
    /// What a save puts in its place; `{n}` is the save's number.
    replacement: &'static str,
    /// Whether `GET` of a path the app does not have is `404`.
    unknown_page_404: bool,
    /// Whether the walk starts from the module scripts of `GET /` (rather than `page_module`).
    html_entries: bool,
}

/// The official SvelteKit scaffold's root page, `src/routes/+page.svelte`
/// (`e2e/apps/node/sveltekit-scaffold`, the `sv` minimal template).
const SVELTEKIT_SCAFFOLD: Framework = Framework {
    app: "sveltekit-scaffold",
    origin: "sveltekit-scaffold",
    page_text: "Welcome to SvelteKit",
    page_module: "/src/routes/+page.svelte",
    source: "/src/routes/+page.svelte",
    anchor: "Welcome to SvelteKit",
    replacement: "E2E-EDIT-{n} Welcome to SvelteKit",
    unknown_page_404: true,
    html_entries: false,
};

/// React Router's official home route, which renders the `Welcome` component. The page's
/// title is server-rendered, and the save edits `Welcome`'s "What's next?".
const REACT_ROUTER: Framework = Framework {
    app: "react-router",
    origin: "react-router-scaffold",
    page_text: "New React Router App",
    page_module: "/app/routes/home.tsx",
    source: "/app/welcome/welcome.tsx",
    anchor: "What&apos;s next?",
    replacement: "E2E-EDIT-{n} What&apos;s next?",
    unknown_page_404: false,
    html_entries: true,
};

#[test]
fn sveltekit_scaffold_dev_serves_its_page_and_shows_a_hot_edit_on_every_node_line() {
    serves_and_reports_an_edit(&SVELTEKIT_SCAFFOLD);
}

#[test]
fn react_router_dev_serves_its_page_and_shows_a_hot_edit_on_every_node_line() {
    serves_and_reports_an_edit(&REACT_ROUTER);
}

/// Boots `framework` under `blastit dev` on each Node under test, one boot at a time,
/// and checks the page, its client module, and the hot edit.
fn serves_and_reports_an_edit(framework: &Framework) {
    let leg = Leg {
        app: framework.app,
        test: "hmr-frameworks",
        served: Served::FromSource,
        env: &[],
        serve: None,
    };
    for_each_leg(
        &leg,
        |project| restore(framework, project),
        |boot, line| {
            assert_dev_shape(boot, line);
            serves_the_page(boot, framework, line);
            walks_the_graph(boot, framework, line);
            reports_an_edit(boot, framework, line);
        },
    );
}

/// Puts the framework's source file back to the origin's text before each boot.
fn restore(framework: &Framework, project: &Path) {
    let relative = &framework.source[1..];
    fs::copy(
        Path::new(APPS).join(framework.origin).join(relative),
        project.join(relative),
    )
    .expect("restore the source file");
}

/// A dev boot has no build to serve and no entrypoint to load: Vite answers every
/// request from source.
fn assert_dev_shape(boot: &Boot, line: &str) {
    assert!(
        !boot.project.join("build").exists(),
        "{line}: a dev boot finds a build/ directory"
    );
    let blastfile = fs::read_to_string(boot.project.join("Blastfile")).expect("the Blastfile");
    assert!(
        !blastfile.contains("entrypoint"),
        "{line}: the dev Blastfile names an entrypoint:\n{blastfile}"
    );
}

/// `GET /` is the app's page, and the page's client module is served as JavaScript.
fn serves_the_page(boot: &Boot, framework: &Framework, line: &str) {
    let page = boot.get("/");
    assert_eq!(page.status, 200, "{line}: GET /: {}", boot.log());
    let kind = page.header("content-type").unwrap_or("");
    assert!(
        kind.starts_with("text/html"),
        "{line}: / is served as text/html, got {kind:?}"
    );
    assert!(
        page.body.contains(framework.page_text),
        "{line}: the page renders {:?}:\n{}",
        framework.page_text,
        page.body
    );

    let module = boot.get(framework.page_module);
    assert_eq!(
        module.status,
        200,
        "{line}: GET {}: {}",
        framework.page_module,
        boot.log()
    );
    let kind = module.header("content-type").unwrap_or("");
    assert!(
        kind.starts_with("text/javascript") || kind.starts_with("application/javascript"),
        "{line}: {} is served as {kind:?}",
        framework.page_module
    );

    if framework.unknown_page_404 {
        let missing = boot.get("/no/such/page");
        assert_eq!(
            missing.status,
            404,
            "{line}: GET /no/such/page: {}",
            boot.log()
        );
    }
}

/// The module graph a browser loads from the page: from the module scripts of `GET /` (React
/// Router's entry is in its server-rendered html), else from the page's client module.
fn walks_the_graph(boot: &Boot, framework: &Framework, line: &str) {
    let entries = if framework.html_entries {
        let urls = vite_hmr::page_module_urls(&boot.get("/").body);
        assert!(
            !urls.is_empty(),
            "{line}: GET / names no module script to load"
        );
        urls
    } else {
        vec![framework.page_module.to_owned()]
    };
    vite_hmr::walk_module_graph(boot, &entries, true, line);
}

/// The hot edit. The source file is requested first, so it is in Vite's module graph;
/// the socket opens and reads Vite's greeting; then a real save is repeated until Vite
/// reports the file, and the next `GET /` shows the saved text.
fn reports_an_edit(boot: &Boot, framework: &Framework, line: &str) {
    let reply = boot.get(framework.source);
    assert_eq!(
        reply.status,
        200,
        "{line}: GET {}: {}",
        framework.source,
        boot.log()
    );
    let mut socket = connected_hmr_socket(boot, line);
    // The supervisor marks a directory a moment after the request that loaded it, and a
    // save before that is not watched yet (as `e2e_node_vite.rs` waits).
    sleep(Duration::from_secs(1));

    // The save is put back when this boot's leg ends, even if the leg panics.
    let _restored = Restored::of(boot.project.join(&framework.source[1..]));
    let marker = edit_until_reported(
        boot,
        &mut socket,
        framework.source,
        framework.anchor,
        |n| framework.replacement.replace("{n}", &n.to_string()),
        line,
    );
    await_served(boot, "/", &marker, line, DEADLINE);
}

/// A project file's original bytes, written back when the guard drops.
struct Restored {
    path: PathBuf,
    original: Vec<u8>,
}

impl Restored {
    fn of(path: PathBuf) -> Self {
        let original = fs::read(&path).expect("the file to edit");
        Self { path, original }
    }
}

impl Drop for Restored {
    fn drop(&mut self) {
        let _ = fs::write(&self.path, &self.original);
    }
}
