#![allow(clippy::unwrap_used, clippy::expect_used)]
// The Node legs drive the `node` view; a build without it has nothing to boot.
#![cfg(feature = "node")]
//! `ADR-0018` point 6 through the real `blastit dev`, on Node 22, 24 and 26.
//!
//! A project with Vite installed beside its `Blastfile` (SvelteKit, React Router)
//! runs Vite inside the view: every request passes through Vite's middleware
//! first, the framework's own dev server answers the pages from source, and the
//! entry is loaded through Vite's module graph when Vite passes a request on. A
//! project without Vite (Hono) is served as its entry.
//!
//! What the legs prove, on the URL `blastit dev` prints:
//!
//! * a GET, a POST with a body (plain and chunked) and a 2 MiB stream complete,
//!   and a page Vite renders is served;
//! * `F1`: the view starts in the project root, where `vite.config.ts` lives;
//! * `/@fs/<a file outside the allow-list>` and `/.env` are refused (`403` under
//!   Vite), and the secret never appears in any response body;
//! * no `BLASTIT_*` name, and no credential the test set on `blastit dev`, reaches
//!   a page the view renders;
//! * a `serve` boot never imports Vite, and a `vite` boot does (the bootstrap's
//!   mode, from the spawn, never from the environment);
//! * a missing `node` is refused by name;
//! * a view whose app starts slowly answers its first request from the app, not
//!   with a queue-timeout `503`.
//!
//! The projects are copied into `CARGO_TARGET_TMPDIR` and installed there, so the
//! checkout is never written to. Dev needs no build: that is what the legs prove.

use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use blastit_testkit::{child, scratch::Scratch, wait};

/// The Node boots and project copies (shared with `e2e_node_prod.rs`).
#[path = "common/node_boot.rs"]
mod node_boot;
/// The loopback ports every boot here takes.
#[path = "common/ports.rs"]
mod ports;
/// The HTTP reader every leg answers through.
#[path = "common/views.rs"]
#[allow(dead_code)]
mod views;

use node_boot::{
    APPS, BINARY, Boot, BootSpec, Leg, NodeUnderTest, SVELTEKIT_SCAFFOLD, Served, copy_tree,
    for_each_leg, lab, node_env, nodes_under_test, prepared_served,
};
use ports::{boot_on_free_port, output_lost_the_port};
use views::Response;

const BOOTSTRAP: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../blastit-view-node/bootstrap/view.mjs"
);
/// The value the legs set on `blastit dev` under a `BLASTIT_` name (stage 0 strips
/// it before any view starts), and write into a `.env` and a file outside the
/// allow-list. No response body may contain it.
const CREDENTIAL: &str = "credential-7f3a9c-do-not-serve";
/// Twice the initial window: the response completes only through `WINDOW`.
const BIG: usize = 2 * 1024 * 1024;
/// A stand-in `vite` that records its own import. The bootstrap must import it in
/// `vite` mode and never in `serve` mode.
const FAKE_VITE: &str = r#"import { EventEmitter } from 'node:events';
import { writeFileSync } from 'node:fs';
writeFileSync(new URL('../../vite-imported', import.meta.url), 'imported\n');
// The internals `view.mjs` checks before READY (`verifyViteInternals`), each in the shape a real
// Vite has, so the view passes every check and reaches its socket (the test's stop point).
export class DevEnvironment {
  listen() {}
}
export async function createServer(options) {
  const moduleGraph = { idToModuleMap: new Map(), getModulesByFile: () => [], invalidateModule() {} };
  const client = Object.assign(new DevEnvironment(), {
    moduleGraph,
    pluginContainer: { buildStart: async () => {} },
  });
  return {
    config: { server: { hmr: { server: options.server.hmr.server } } },
    environments: { client },
    middlewares: (req, res, next) => next(),
    transformIndexHtml: async (url, html) => html,
    ssrLoadModule: async () => ({}),
    watcher: { listeners: () => [] },
  };
}
"#;

/// The `libblastit_node` addon `make node-shim` built, which the bootstrap loads.
fn shim_path() -> PathBuf {
    let libc = if cfg!(target_env = "musl") {
        "musl"
    } else {
        "gnu"
    };
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../../target/node-shim/libblastit_node-{}-{libc}.node",
        std::env::consts::ARCH
    ));
    assert!(
        file.is_file(),
        "no Node shim at {}: run `make node-shim` first",
        file.display()
    );
    file
}

/// A file beside the project, where Vite's allow-list does not reach: it holds
/// the credential, so a leak is visible in any body that carries it.
fn outside_secret(test: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("node-dev-secrets")
        .join(test);
    blastit_testkit::fs::create_dirs(&dir).expect("secret directory");
    let file = dir.join("secret.txt");
    fs::write(&file, CREDENTIAL).expect("write the secret");
    file
}

/// `blastit dev` on `project` with `node`, carrying the test credential (every dev
/// boot does) and `settings`. `first` is the path whose answer is returned too.
fn boot_dev(
    project: &Path,
    node: &Path,
    tag: &str,
    first: &str,
    settings: &[(&str, &str)],
) -> (Boot, Response) {
    let mut extra: Vec<(&str, &str)> = vec![("BLASTIT_TEST_CREDENTIAL", CREDENTIAL)];
    extra.extend_from_slice(settings);
    let env = node_env(node, &extra);
    Boot::start_first(project, tag, &env, &[], first)
}

/// [`boot_dev`] polling `/`, the boot most legs want.
fn start_dev(project: &Path, node: &Path, tag: &str) -> Boot {
    boot_dev(project, node, tag, "/", &[]).0
}

/// Runs `body` against a `blastit dev` boot of `app` on each Node under test, one
/// boot at a time (see [`for_each_leg`]). The fixture is put back before each boot.
fn for_each_node(app: &str, test: &str, body: impl Fn(&Boot, &str)) {
    let leg = Leg {
        app,
        test,
        served: Served::FromSource,
        env: &[("BLASTIT_TEST_CREDENTIAL", CREDENTIAL)],
        serve: None,
    };
    for_each_leg(&leg, |project| restore_fixture(app, project), body);
}

fn assert_no_credential(reply: &Response, line: &str, what: &str) {
    assert!(
        !reply.body.contains(CREDENTIAL),
        "{line}: {what} carries the credential"
    );
}

#[test]
fn sveltekit_dev_serves_get_post_and_a_stream_through_vite_on_every_node_line() {
    let secret = outside_secret("sveltekit-dev");
    for_each_node("sveltekit", "sveltekit-dev", |boot, line| {
        let hello = boot.get("/hello");
        assert_eq!(hello.status, 200, "{line}: {}", boot.log());
        assert_eq!(hello.body, "hello from sveltekit", "{line}");

        let echo = boot.request(
            "POST",
            "/echo",
            &[("Content-Type", "application/json")],
            Some(b"ping"),
        );
        assert_eq!(
            echo.body, "echo:ping",
            "{line}: the POST body arrived whole"
        );

        let chunked = boot.request(
            "POST",
            "/echo",
            &[
                ("Content-Type", "application/json"),
                ("Transfer-Encoding", "chunked"),
            ],
            Some(b"ping"),
        );
        assert_eq!(
            chunked.body, "echo:ping",
            "{line}: a chunked POST body arrived whole"
        );

        let big = boot.get("/big");
        assert_eq!(big.status, 200, "{line}");
        assert_eq!(big.body.len(), BIG, "{line}: the stream completed");
        assert!(
            big.body.bytes().all(|byte| byte == b'a'),
            "{line}: every byte arrived"
        );

        // A page Vite's SSR plugin renders from source.
        let form = boot.get("/form");
        assert_eq!(form.status, 200, "{line}: {}", boot.log());
        assert!(form.body.contains("<form"), "{line}: the page is rendered");

        // F5: a same-origin form post runs the action under Vite too. SvelteKit's
        // dev server does not enforce its form-origin check (as `npm run dev`), so
        // only the same-origin leg is asserted here; `e2e_node_prod.rs` asserts the
        // production refusal.
        let origin = format!("http://127.0.0.1:{}", boot.port);
        let posted = boot.request(
            "POST",
            "/form",
            &[
                ("Content-Type", "application/x-www-form-urlencoded"),
                ("Origin", origin.as_str()),
            ],
            Some(b"name=grace"),
        );
        assert_eq!(posted.status, 200, "{line}: {}", boot.log());
        assert!(posted.body.contains("grace"), "{line}: the action ran");

        // F1: the view's working directory is the project root.
        let cwd = boot.get("/cwd");
        assert_eq!(cwd.status, 200, "{line}");
        assert_eq!(
            fs::canonicalize(cwd.body.trim()).expect("the reported cwd"),
            fs::canonicalize(&boot.project).expect("the project"),
            "{line}: F1: a view starts in the project root"
        );

        // The environment a page Vite renders: no Blastit name, no credential.
        let env = boot.get("/env");
        assert_eq!(env.status, 200, "{line}: {}", boot.log());
        assert!(
            !env.body.contains("BLASTIT_"),
            "{line}: no BLASTIT_ name reaches a page"
        );
        assert_no_credential(&env, line, "the environment page");

        // Vite's allow-list: a file outside it and the project's dotenv file.
        let denied = boot.get(&format!("/@fs{}", secret.display()));
        assert_eq!(denied.status, 403, "{line}: /@fs outside the allow-list");
        assert_no_credential(&denied, line, "the refused /@fs response");

        let dotenv = boot.get("/.env");
        assert_eq!(dotenv.status, 403, "{line}: /.env is denied");
        assert_no_credential(&dotenv, line, "the refused /.env response");
    });
}

#[test]
fn hono_dev_serves_its_entry_where_no_vite_is_installed_on_every_node_line() {
    let secret = outside_secret("hono-dev");
    for_each_node("hono", "hono-dev", |boot, line| {
        let hello = boot.get("/hello");
        assert_eq!(hello.status, 200, "{line}: {}", boot.log());
        assert_eq!(hello.body, "hello from hono", "{line}");

        let echo = boot.request(
            "POST",
            "/echo",
            &[("Content-Type", "text/plain")],
            Some(b"ping"),
        );
        assert_eq!(
            echo.body, "echo:ping",
            "{line}: the POST body arrived whole"
        );

        let chunked = boot.request(
            "POST",
            "/echo",
            &[
                ("Content-Type", "text/plain"),
                ("Transfer-Encoding", "chunked"),
            ],
            Some(b"ping"),
        );
        assert_eq!(chunked.body, "echo:ping", "{line}: a chunked POST arrived");

        let big = boot.get("/big");
        assert_eq!(big.body.len(), BIG, "{line}: the stream completed");

        let cwd = boot.get("/cwd");
        assert_eq!(
            fs::canonicalize(cwd.body.trim()).expect("the reported cwd"),
            fs::canonicalize(&boot.project).expect("the project"),
            "{line}: F1: a view starts in the project root"
        );

        let env = boot.get("/env");
        assert_eq!(
            env.body, "[]",
            "{line}: no BLASTIT_* or NODE_* name reaches the app"
        );

        // Nothing Vite-shaped is served here: the file is the app's to answer, not a
        // file server's, so the dotenv and the outside file are not a 200.
        for path in ["/.env".to_owned(), format!("/@fs{}", secret.display())] {
            let reply = boot.get(&path);
            assert_ne!(reply.status, 200, "{line}: {path} is not served");
            assert_no_credential(&reply, line, &path);
        }
    });
}

#[test]
fn react_router_dev_serves_get_post_and_a_stream_through_vite_on_every_node_line() {
    let secret = outside_secret("react-router-dev");
    for_each_node("react-router", "react-router-dev", |boot, line| {
        let root = boot.get("/");
        assert_eq!(root.status, 200, "{line}: {}", boot.log());
        assert!(root.body.contains("<html"), "{line}: a page is rendered");

        let echo = boot.request(
            "POST",
            "/echo",
            &[("Content-Type", "text/plain")],
            Some(b"ping"),
        );
        assert_eq!(echo.body, "echo:ping", "{line}: the action read the body");

        let chunked = boot.request(
            "POST",
            "/echo",
            &[
                ("Content-Type", "text/plain"),
                ("Transfer-Encoding", "chunked"),
            ],
            Some(b"ping"),
        );
        assert_eq!(
            chunked.body, "echo:ping",
            "{line}: a chunked POST body arrived whole"
        );

        let big = boot.get("/big");
        assert_eq!(big.status, 200, "{line}");
        assert_eq!(big.body.len(), BIG, "{line}: the stream completed");

        let denied = boot.get(&format!("/@fs{}", secret.display()));
        assert_eq!(denied.status, 403, "{line}: /@fs outside the allow-list");
        assert_no_credential(&denied, line, "the refused /@fs response");

        let dotenv = boot.get("/.env");
        assert_eq!(dotenv.status, 403, "{line}: /.env is denied");
        assert_no_credential(&dotenv, line, "the refused /.env response");
    });
}

#[test]
fn dev_names_blastit_node_when_the_node_binary_is_missing() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("node-dev-missing-node");
    blastit_testkit::fs::create_dirs(&dir).expect("the fixture directory");
    fs::write(
        dir.join("Blastfile"),
        "app \"missing\"\n\nentrypoint node \"server.mjs\"\n\nview site \"/*\" {\n}\n",
    )
    .expect("write the Blastfile");
    fs::write(
        dir.join("server.mjs"),
        "export function handler(req, res) { res.end(); }\n",
    )
    .expect("write the entry");
    let output = boot_on_free_port(
        |port| {
            Command::new(BINARY)
                .arg("dev")
                .arg("--port")
                .arg(port.to_string())
                .current_dir(&dir)
                .env_clear()
                .env("PATH", "/usr/local/bin:/usr/bin:/bin")
                .env("BLASTIT_NODE", dir.join("no-such-node"))
                .env("BLASTIT_MEM_HIGH_WATERMARK", "100")
                .stdin(Stdio::null())
                .output()
                .expect("run blastit dev")
        },
        output_lost_the_port,
    );
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("BLASTIT_NODE"), "{stderr}");
}

#[test]
fn serve_mode_never_imports_vite_and_vite_mode_does() {
    let node = nodes_under_test().remove(0);
    let scratch = Scratch::shared(
        Path::new(env!("CARGO_TARGET_TMPDIR")),
        "e2e-node-dev",
        "vite-probe",
    );
    let dir = scratch.path().to_path_buf();
    blastit_testkit::fs::create_dirs(&dir.join("node_modules/vite")).expect("a fake vite");
    fs::write(
        dir.join("node_modules/vite/package.json"),
        r#"{"name":"vite","version":"7.0.0","type":"module","exports":{".":"./index.js"}}"#,
    )
    .expect("write the fake vite manifest");
    fs::write(dir.join("node_modules/vite/index.js"), FAKE_VITE).expect("write the fake vite");
    fs::write(
        dir.join("server.mjs"),
        "export function handler(req, res) { res.end('ok'); }\n",
    )
    .expect("write the entry");
    for mode in ["serve", "vite"] {
        let marker = dir.join("vite-imported");
        let _ = fs::remove_file(&marker);
        // `--view-fd=999` is not open in the child, so the bootstrap stops at its
        // socket, after every import and every Vite-internal check it makes before READY
        // (`FAKE_VITE` has each internal, so the checks pass).
        // The bootstrap takes its shim as a descriptor (`--shim-fd`), as the spawn passes it:
        // the shell opens the shim on descriptor 9, which `node` inherits across its exec.
        let mut child = Command::new("/bin/sh")
            .arg("-c")
            .arg(
                "exec 9<\"$0\" && exec \"$1\" --disable-proto=delete \"$2\" --view-fd=999 \
                 --shim-fd=9 --entry=\"$3\" --mode=\"$4\" --frame-max=1048576",
            )
            .arg(shim_path())
            .arg(&node.path)
            .arg(BOOTSTRAP)
            .arg(dir.join("server.mjs"))
            .arg(mode)
            .current_dir(&dir)
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(File::create(dir.join(format!("{mode}-stderr.txt"))).expect("stderr log"))
            .spawn()
            .expect("spawn the bootstrap");
        assert!(
            child::wait_or_kill(&mut child, wait::PATIENCE).is_some(),
            "the {mode} bootstrap did not stop"
        );
        assert_eq!(
            marker.exists(),
            mode == "vite",
            "--mode={mode}: the bootstrap imported vite: {}",
            fs::read_to_string(dir.join(format!("{mode}-stderr.txt"))).unwrap_or_default()
        );
    }
}

/// Every stdout event of a boot (`BLASTIT_LOG_FORMAT=json`), in order.
fn events(boot: &Boot) -> Vec<serde_json::Value> {
    fs::read_to_string(boot.dir.join("stdout.txt"))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

fn events_named(boot: &Boot, name: &str) -> Vec<serde_json::Value> {
    events(boot)
        .into_iter()
        .filter(|event| event["event"] == name)
        .collect()
}

/// The view's process id, read from the application on the printed URL.
fn view_pid(boot: &Boot) -> u32 {
    let reply = boot.get("/pid");
    assert_eq!(reply.status, 200, "{}", boot.log());
    reply.body.trim().parse().expect("the view's pid")
}

/// Puts the leg's own sources back into its project copy, before each boot. It runs when
/// no watcher is live, so a restore is never a save that a reload sees.
///
/// SvelteKit's project is the official scaffold with its overlay: the whole scaffold is
/// copied back first, because the cold-edit leg appends to its `package.json` and
/// `vite.config.ts`, then the overlay. `copy_tree` only copies over the project and removes
/// nothing, so the `node_modules` the install put there stays. React Router's project is
/// scaffolded and its fixture is not copied here; every other app is copied from its fixture.
fn restore_fixture(app: &str, project: &Path) {
    match app {
        "react-router" => {}
        "sveltekit" => {
            copy_tree(&Path::new(APPS).join(SVELTEKIT_SCAFFOLD), project);
            copy_tree(&Path::new(APPS).join(app), project);
        }
        _ => copy_tree(&Path::new(APPS).join(app), project),
    }
    fs::write(project.join(".env"), format!("SECRET={CREDENTIAL}\n")).expect("the project's .env");
    if app == "sveltekit" {
        write_many_modules(project);
    }
}

/// How many modules the many-modules leg imports.
const MANY: usize = 80;

/// The directory names of the many-modules leg: long, so the paths one report carries
/// are more than 32 KiB, and the modules are more than 64 paths.
fn many_segments() -> Vec<String> {
    (0..6)
        .map(|level| format!("{:-<60}", format!("level{level}")))
        .collect()
}

fn many_dir(project: &Path) -> PathBuf {
    many_segments()
        .iter()
        .fold(project.join("src/lib/many"), |dir, segment| {
            dir.join(segment)
        })
}

/// The SvelteKit route, its index and the `MANY` modules, written before each boot.
fn write_many_modules(project: &Path) {
    let dir = many_dir(project);
    blastit_testkit::fs::create_dirs(&dir).expect("the long-named directory");
    let relative = many_segments().join("/");
    let mut index = String::new();
    for i in 0..MANY {
        fs::write(
            dir.join(format!("m{i:03}.js")),
            format!("export const id = {i};\n"),
        )
        .expect("a module");
        index.push_str(&format!(
            "import {{ id as v{i} }} from './{relative}/m{i:03}.js';\n"
        ));
    }
    let names: Vec<String> = (0..MANY).map(|i| format!("v{i}")).collect();
    index.push_str(&format!("export const ids = [{}];\n", names.join(", ")));
    fs::write(project.join("src/lib/many/index.js"), index).expect("the index");
    let route = project.join("src/routes/many");
    blastit_testkit::fs::create_dirs(&route).expect("the route directory");
    fs::write(
        route.join("+server.js"),
        "import { ids } from '#lib/many/index.js';\n\nexport function GET() {\n\treturn new Response(ids.join(','), { headers: { 'content-type': 'text/plain' } });\n}\n",
    )
    .expect("the route");
}

/// A `.env` edit is a cold change: Vite's own restart is off (`watch: null`), so the
/// view restarts on the same URL, as for a config edit.
#[test]
fn sveltekit_env_edits_restart_the_view_on_the_same_url_on_every_node_line() {
    for_each_node("sveltekit", "sveltekit-env", |boot, line| {
        let before = view_pid(boot);
        assert_eq!(boot.get("/hot").body, "hot-js-v1", "{line}");
        settle();
        fs::write(
            boot.project.join(".env"),
            format!("SECRET={CREDENTIAL}\nEXTRA=1\n"),
        )
        .expect("edit .env");
        let after = await_new_pid(boot, before, ".env", line);
        assert_eq!(
            boot.get("/hot").body,
            "hot-js-v1",
            "{line}: the new view serves"
        );
        assert_eq!(reloads_of(boot, ".env").len(), 1, "{line}: one save");
        assert_ne!(after, before, "{line}");
    });
}

/// Eighty modules under long names, imported through one index, are reported whole
/// (more than one batch), and a save to the first or last of them refreshes the view:
/// a dropped or cut batch would leave a module unwatched, and its save would never reload.
#[test]
fn sveltekit_many_long_modules_are_all_reported_and_each_save_reloads_on_every_node_line() {
    for_each_node("sveltekit", "sveltekit-many", |boot, line| {
        let mut want: Vec<String> = (0..MANY).map(|i| i.to_string()).collect();
        assert_eq!(
            boot.get("/many").body,
            want.join(","),
            "{line}: every module evaluates"
        );
        settle();
        for (index, value) in [(0usize, 1000usize), (MANY - 1, 2079)] {
            let name = format!("m{index:03}.js");
            fs::write(
                many_dir(&boot.project).join(&name),
                format!("export const id = {value};\n"),
            )
            .expect("save a module");
            await_reload(boot, &name, line);
            want[index] = value.to_string();
            await_body(boot, "/many", &want.join(","), line);
        }
        sleep(Duration::from_millis(400));
        assert_eq!(reloads_of(boot, "m000.js").len(), 1, "{line}");
        assert_eq!(reloads_of(boot, "m079.js").len(), 1, "{line}");
    });
}

/// The docs' quick start, as written: the Blastfile and the `handler.mjs` the page
/// shows, in a fresh project with no `node_modules`, served by `blastit dev` on the
/// printed URL.
#[test]
fn the_quick_start_blastfile_and_handler_serve_from_a_fresh_project() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("node-dev-quick-start");
    blastit_testkit::fs::create_dirs(&dir).expect("the quick-start project");
    fs::write(
        dir.join("Blastfile"),
        "app \"site\"\n\nentrypoint node \"handler.mjs\"\n\nview site \"/*\" {}\n",
    )
    .expect("the Blastfile");
    fs::write(
        dir.join("handler.mjs"),
        "export default {\n  fetch: () => new Response(\"hello from your handler\", { headers: { \"content-type\": \"text/plain\" } }),\n};\n",
    )
    .expect("the handler");
    let spec = BootSpec {
        tag: "quick-start",
        env: &[("BLASTIT_TEST_CREDENTIAL", CREDENTIAL)],
        args: &[],
        ready: "/",
    };
    Boot::on_each_node(
        &nodes_under_test(),
        &dir,
        &spec,
        |_| {},
        |boot, node| {
            let reply = boot.get("/");
            assert_eq!(reply.status, 200, "{}: {}", node.version, boot.log());
            assert_eq!(reply.body, "hello from your handler", "{}", node.version);
        },
    );
}

/// `R7` in `dev`: a `node` another uid can write (`0775`, `0777`, `0757`) starts
/// and serves, and no line of the boot names it. The binary's rule is production's,
/// and `dev` admits it silently; the shim and the entry keep their own advisory.
/// Each `node` is a copy this test owns; the host's binary is never chmodded.
#[test]
fn dev_starts_a_node_another_uid_can_write_without_a_line_about_it() {
    let node = nodes_under_test().remove(0);
    let scratch = Scratch::shared(
        Path::new(env!("CARGO_TARGET_TMPDIR")),
        "e2e-node-dev",
        "node-writable",
    );
    let dir = scratch.path().to_path_buf();
    fs::write(
        dir.join("Blastfile"),
        "app \"site\"\n\nentrypoint node \"handler.mjs\"\n\nview site \"/*\" {}\n",
    )
    .expect("the Blastfile");
    fs::write(
        dir.join("handler.mjs"),
        "export default {\n  fetch: () => new Response(\"hello from your handler\", { headers: { \"content-type\": \"text/plain\" } }),\n};\n",
    )
    .expect("the handler");
    for name in ["Blastfile", "handler.mjs"] {
        fs::set_permissions(dir.join(name), fs::Permissions::from_mode(0o644))
            .expect("the project mode");
    }

    for mode in [0o775, 0o777, 0o757] {
        let copy_dir = dir.join(format!("node-{mode:o}"));
        blastit_testkit::fs::create_dirs(&copy_dir).expect("the copy's directory");
        let copy = copy_dir.join("node");
        fs::copy(&node.path, &copy).expect("copy node");
        fs::set_permissions(&copy, fs::Permissions::from_mode(mode)).expect("chmod the copy");
        let boot = start_dev(&dir, &copy, &format!("writable-{mode:o}"));
        let reply = boot.get("/");
        assert_eq!(reply.status, 200, "mode {mode:o}: {}", boot.log());
        assert_eq!(reply.body, "hello from your handler", "mode {mode:o}");
        let shown = fs::canonicalize(&copy)
            .expect("the copy's canonical path")
            .display()
            .to_string();
        // The `runtime` line names the binary on purpose (`ADR-0018` §8.1: what the
        // boot runs). Every other line, advisories included, must stay silent.
        let named: Vec<String> = boot
            .log()
            .lines()
            .filter(|line| line.contains(&shown) && !line.contains("\"event\":\"runtime\""))
            .map(str::to_owned)
            .collect();
        assert!(
            named.is_empty(),
            "mode {mode:o}: no line but `runtime` names the binary: {named:?}\n{}",
            boot.log()
        );
    }
}

/// The app's own start-up work, put before the Hono entry: its `fetch` is exported
/// three seconds after the view starts.
const SLOW_START: &str = "await new Promise((r) => setTimeout(r, 3000));";

/// The Hono fixture in a fresh project, with `prefix` put before its entry.
fn slowed_hono_project(test: &str, node: &NodeUnderTest, prefix: &str) -> PathBuf {
    let project = prepared_served(Served::FromSource, "hono", test, node);
    let entry =
        fs::read_to_string(Path::new(APPS).join("hono/handler.mjs")).expect("the Hono entry");
    fs::write(project.join("handler.mjs"), format!("{prefix}\n{entry}")).expect("the slowed entry");
    project
}

/// The view is READY three seconds after its first request arrives, because the
/// app itself is slow to start. That is a cold start, not a queue wait, so with
/// `BLASTIT_QUEUE_TIMEOUT=1s` the first request, `GET /hello`, is answered by the app.
#[test]
fn a_slow_starting_view_answers_its_first_request_from_the_app() {
    let node = nodes_under_test().remove(0);
    let project = slowed_hono_project("hono-slow-start", &node, SLOW_START);
    let (boot, first) = boot_dev(
        &project,
        &node.path,
        "hono-slow-start",
        "/hello",
        &[("BLASTIT_QUEUE_TIMEOUT", "1s")],
    );
    assert_eq!(first.status, 200, "{}: {}", node.version, boot.log());
    assert_eq!(first.body, "hello from hono", "{}", node.version);
}

/// `blastit dev` has no first-request bound. With both timeouts at `1s` the
/// production bound for a cold route is `1s`, below the view's three-second
/// start, so production would refuse this request `503`; `dev` waits for the
/// view and the app answers.
#[test]
fn dev_waits_for_a_first_view_that_starts_past_the_production_bound() {
    let node = nodes_under_test().remove(0);
    let project = slowed_hono_project("hono-slow-start-unbounded", &node, SLOW_START);
    let (boot, first) = boot_dev(
        &project,
        &node.path,
        "hono-slow-start-unbounded",
        "/hello",
        &[
            ("BLASTIT_QUEUE_TIMEOUT", "1s"),
            ("BLASTIT_REQUEST_TIMEOUT", "1s"),
        ],
    );
    assert_eq!(first.status, 200, "{}: {}", node.version, boot.log());
    assert_eq!(first.body, "hello from hono", "{}", node.version);
}

/// The supervisor absorbs a view's loaded-file report and marks its directory a
/// moment after the request that made it; a save before that is not watched yet.
fn settle() {
    sleep(Duration::from_secs(1));
}

/// Polls `path` (bounded) until its body is `want`, and names the boot's log if not.
fn await_body(boot: &Boot, path: &str, want: &str, line: &str) {
    let limit = lab::probe_limit();
    let deadline = Instant::now() + limit;
    loop {
        if let Some(reply) = boot.try_get(path, limit)
            && reply.status == 200
            && reply.body == want
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{line}: GET {path} never showed {want:?}:\n{}",
            boot.log()
        );
        sleep(Duration::from_millis(200));
    }
}

/// Polls `/pid` (bounded) until the view answers as a different process, after
/// the save of `file` has finished reloading.
///
/// A `Blastfile` or `preload` save re-execs stage 1 and stops the scheduler once
/// its views are gone (`ADR-0014` §4). A request the old scheduler still held then
/// is never answered (#318), so a cycled reload (`blastfile` or `preload`) awaits
/// that scheduler's exit before the first poll, which closes that window. A reload
/// that stops no scheduler leaves the one scheduler serving: a request already
/// dispatched to it is answered by that scheduler once the new view is up, and
/// blastit itself answers `503` or `504` at the probe limit. So the deadline and
/// each poll's read are the one probe limit (`BLASTIT_PROBE_TIMEOUT_MS`), with no
/// retry cadence: a poll with no answer at that limit has outlasted blastit's bound.
fn await_new_pid(boot: &Boot, old: u32, file: &str, line: &str) -> u32 {
    await_reload(boot, file, line);
    let cycled = reloads_of(boot, file)
        .last()
        .is_some_and(|reload| matches!(reload["reason"].as_str(), Some("blastfile" | "preload")));
    if cycled {
        await_scheduler_exit(boot, line);
    }
    let limit = lab::probe_limit();
    let deadline = Instant::now() + limit;
    loop {
        if let Some(reply) = boot.try_get("/pid", limit)
            && let Ok(pid) = reply.body.trim().parse::<u32>()
            && reply.status == 200
            && pid != old
        {
            return pid;
        }
        assert!(
            Instant::now() < deadline,
            "{line}: the view was never restarted (still {old}):\n{}",
            boot.log()
        );
        sleep(Duration::from_millis(200));
    }
}

/// Polls (bounded) until the scheduler the latest reload stopped has exited: its
/// `process.exited` names no route. The scheduler is stopped by `DRAIN` on a reload
/// cycle and exits on its own (`status`, `0`); a `SIGTERM` (`signal`, `15`) is the
/// fallback. Until then a request can still reach it.
fn await_scheduler_exit(boot: &Boot, line: &str) {
    boot.await_log_with(
        lab::probe_limit(),
        line,
        "the reload's scheduler never exited",
        |_| scheduler_exited(&events(boot)),
        || sleep(Duration::from_millis(100)),
    );
}

/// Whether the latest `dev.reload` is followed by the exit of a scheduler that named no
/// route, from `status` `0` or a `SIGTERM` fallback.
fn scheduler_exited(all: &[serde_json::Value]) -> bool {
    all.iter()
        .rposition(|event| event["event"] == "dev.reload")
        .is_some_and(|reload| {
            all[reload..].iter().any(|event| {
                event["event"] == "process.exited"
                    && event.get("route").is_none()
                    && (event["signal"] == 15 || event["status"] == 0)
            })
        })
}

/// Polls (bounded) until a `dev.reload` names `file`.
fn await_reload(boot: &Boot, file: &str, line: &str) {
    boot.await_log_with(
        lab::probe_limit(),
        line,
        &format!("no dev.reload names {file}"),
        |_| !reloads_of(boot, file).is_empty(),
        || sleep(Duration::from_millis(100)),
    );
}

/// The reloads whose `files` name `file`, in order.
fn reloads_of(boot: &Boot, file: &str) -> Vec<serde_json::Value> {
    events_named(boot, "dev.reload")
        .into_iter()
        .filter(|event| {
            event["files"].as_array().is_some_and(|files| {
                files
                    .iter()
                    .any(|f| f.as_str().is_some_and(|f| f.ends_with(file)))
            })
        })
        .collect()
}

#[test]
fn sveltekit_hot_edits_show_on_the_next_get_in_the_same_view_on_every_node_line() {
    for_each_node("sveltekit", "sveltekit-hot", |boot, line| {
        let pid = view_pid(boot);
        assert_eq!(boot.get("/hot").body, "hot-js-v1", "{line}");
        assert!(
            boot.get("/hot-page").body.contains("hot component v1"),
            "{line}"
        );
        settle();

        // A real content change to a module of the graph, then the next GET renders it.
        fs::write(
            boot.project.join("src/lib/hot.js"),
            "export const HOT_VERSION = 'hot-js-v2';\n",
        )
        .expect("edit hot.js");
        await_body(boot, "/hot", "hot-js-v2", line);

        // F3: a Svelte component needs a real content change, not a touch.
        fs::write(
            boot.project.join("src/lib/Hot.svelte"),
            "<p id=\"hot-component\">hot component v2</p>\n",
        )
        .expect("edit Hot.svelte");
        let limit = lab::probe_limit();
        let deadline = Instant::now() + limit;
        while !boot
            .try_get("/hot-page", limit)
            .is_some_and(|reply| reply.body.contains("hot component v2"))
        {
            assert!(
                Instant::now() < deadline,
                "{line}: the component never refreshed:\n{}",
                boot.log()
            );
            sleep(Duration::from_millis(200));
        }

        // The same process answered throughout: a hot change restarts nothing.
        assert_eq!(view_pid(boot), pid, "{line}: a hot change keeps the view");
        assert!(
            events_named(boot, "process.exited").is_empty(),
            "{line}: no view exited:\n{}",
            boot.log()
        );
        // The View filter is still on, and no call reached the kernel's kill path
        // (a SIGSYS would have killed the view, which the pid check already shows).
        let status = fs::read_to_string(format!("/proc/{pid}/status")).expect("the view's status");
        assert!(
            status.lines().any(|l| l == "Seccomp:\t2"),
            "{line}: the View filter is on: {status}"
        );
        assert!(
            !boot.log().contains("SIGSYS") && !boot.log().contains("Bad system call"),
            "{line}: no SIGSYS:\n{}",
            boot.log()
        );
        // The reload follows each save after the 50 ms quiet window: wait for both, and
        // past the window, so a save counted before its reload is not a missing one.
        await_reload(boot, "src/lib/hot.js", line);
        await_reload(boot, "Hot.svelte", line);
        sleep(Duration::from_millis(400));
        // One save is one reload, naming the file, and the view it refreshed.
        assert_eq!(
            reloads_of(boot, "src/lib/hot.js").len(),
            1,
            "{line}: one save"
        );
        let reload = &reloads_of(boot, "hot.js")[0];
        assert_eq!(
            reload["reason"], "hot",
            "{line}: a Vite module refreshes in place"
        );
        assert_eq!(reload["routes"], serde_json::json!(["site"]), "{line}");
        assert_eq!(reloads_of(boot, "Hot.svelte").len(), 1, "{line}: one save");
        // F1: the view still starts in the project root.
        let cwd = boot.get("/cwd");
        assert_eq!(
            fs::canonicalize(cwd.body.trim()).expect("the reported cwd"),
            fs::canonicalize(&boot.project).expect("the project"),
            "{line}: F1"
        );
    });
}

#[test]
fn sveltekit_config_and_package_edits_restart_the_view_on_the_same_url_on_every_node_line() {
    for_each_node("sveltekit", "sveltekit-cold", |boot, line| {
        let before = view_pid(boot);
        assert_eq!(boot.get("/hot").body, "hot-js-v1", "{line}");
        settle();

        // Each boot starts from the scaffold's own files: an edit an earlier boot made must
        // not be here, or this leg would append a second copy to a manifest it already edited.
        for name in ["vite.config.ts", "package.json"] {
            let text = fs::read_to_string(boot.project.join(name)).expect(name);
            assert!(
                !text.contains("edited by the test"),
                "{line}: {name} starts edited"
            );
        }

        // A cold file: the view restarts, on the same URL. The scaffold's config is TypeScript.
        let config = boot.project.join("vite.config.ts");
        let mut edited = fs::read_to_string(&config).expect("vite.config.ts");
        edited.push_str("\n// edited by the test\n");
        fs::write(&config, edited).expect("edit vite.config.ts");
        let restarted = await_new_pid(boot, before, "vite.config.ts", line);
        assert_eq!(
            boot.get("/hot").body,
            "hot-js-v1",
            "{line}: the new view serves"
        );
        assert_eq!(reloads_of(boot, "vite.config.ts").len(), 1, "{line}");
        settle();

        // package.json is cold too.
        let manifest = boot.project.join("package.json");
        let text = fs::read_to_string(&manifest).expect("package.json");
        fs::write(
            &manifest,
            text.replacen(
                "\"private\": true,",
                "\"private\": true,\n  \"description\": \"edited by the test\",",
                1,
            ),
        )
        .expect("edit package.json");
        let again = await_new_pid(boot, restarted, "package.json", line);
        assert_ne!(again, restarted, "{line}");
        assert_eq!(reloads_of(boot, "package.json").len(), 1, "{line}");
    });
}

#[test]
fn sveltekit_blastfile_edits_reload_as_before_on_every_node_line() {
    for_each_node("sveltekit", "sveltekit-blastfile", |boot, line| {
        let before = view_pid(boot);
        settle();
        let blastfile = boot.project.join("Blastfile");
        let mut edited = fs::read_to_string(&blastfile).expect("Blastfile");
        edited.push_str("\n# edited by the test\n");
        fs::write(&blastfile, edited).expect("edit Blastfile");
        let after = await_new_pid(boot, before, "Blastfile", line);
        assert_ne!(after, before, "{line}");
        assert_eq!(reloads_of(boot, "Blastfile").len(), 1, "{line}");
        // §4.6 step 7: the replacement image repeats no `ready`. The new view is
        // answering, so the replacement has already reached its serving loop.
        assert_eq!(
            events_named(boot, "ready").len(),
            1,
            "{line}: a reload repeated `ready`:\n{}",
            boot.log()
        );
        assert_eq!(
            boot.get("/hot").body,
            "hot-js-v1",
            "{line}: the new view serves"
        );
    });
}

#[test]
fn hono_entry_edits_restart_the_view_where_no_vite_is_installed_on_every_node_line() {
    for_each_node("hono", "hono-reload", |boot, line| {
        let before = view_pid(boot);
        settle();
        let entry = boot.project.join("handler.mjs");
        let mut edited = fs::read_to_string(&entry).expect("handler.mjs");
        edited.push_str("\n// edited by the test\n");
        fs::write(&entry, edited).expect("edit handler.mjs");
        let after = await_new_pid(boot, before, "handler.mjs", line);
        assert_ne!(after, before, "{line}");
        assert_eq!(reloads_of(boot, "handler.mjs").len(), 1, "{line}");
    });
}

/// A Node app's `Blastfile` and handler in `CARGO_TARGET_TMPDIR/<test>`, with `extra`
/// (a static mount) written before its one view.
fn runtime_project(test: &str, extra: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(test);
    blastit_testkit::fs::create_dirs(&dir).expect("the runtime project");
    fs::write(
        dir.join("Blastfile"),
        format!(
            "app \"site\"\n\nentrypoint node \"handler.mjs\"\n\n{extra}view site \"/*\" {{}}\n"
        ),
    )
    .expect("the Blastfile");
    fs::write(
        dir.join("handler.mjs"),
        "export default {\n  fetch: () => new Response(\"hello from node\", { headers: { \"content-type\": \"text/plain\" } }),\n};\n",
    )
    .expect("the handler");
    dir
}

/// The `runtime` line of each Node boot in `dir` names `node`, the version and the
/// binary the gate resolved (`ADR-0018` §8.1): the pretty line a person reads, and
/// the JSON event, which carry the same facts.
fn assert_runtime_names_node(dir: &Path) {
    let nodes = nodes_under_test();
    let pretty = BootSpec {
        tag: "runtime-pretty",
        env: &[("BLASTIT_LOG_FORMAT", "pretty")],
        args: &[],
        ready: "/",
    };
    Boot::on_each_node(
        &nodes,
        dir,
        &pretty,
        |_| {},
        |boot, node| {
            let version = node.version.trim_start_matches('v');
            let binary = fs::canonicalize(&node.path).expect("the node under test");
            let want = format!("node {version}  binary {}", binary.display());
            let line = boot
                .log()
                .lines()
                .find(|line| line.contains(" runtime "))
                .unwrap_or_default()
                .to_owned();
            assert!(
                line.ends_with(&want),
                "{}: the runtime line is {line:?}, not {want:?}:\n{}",
                node.version,
                boot.log()
            );
        },
    );
    let json = BootSpec {
        tag: "runtime-json",
        env: &[],
        args: &[],
        ready: "/",
    };
    Boot::on_each_node(
        &nodes,
        dir,
        &json,
        |_| {},
        |boot, node| {
            let version = node.version.trim_start_matches('v');
            let binary = fs::canonicalize(&node.path).expect("the node under test");
            let runtime = events_named(boot, "runtime");
            assert_eq!(runtime.len(), 1, "{}: {}", node.version, boot.log());
            assert_eq!(runtime[0]["entrypoint"], "node", "{}", node.version);
            assert_eq!(runtime[0]["version"], version, "{}", node.version);
            assert_eq!(
                runtime[0]["binary"],
                binary.display().to_string(),
                "{}",
                node.version
            );
        },
    );
}

/// `ADR-0018` §8.1: a Node app's boot says `node`, not `static`, on its first line.
#[test]
fn a_node_boot_names_node_its_version_and_binary_on_the_runtime_line() {
    assert_runtime_names_node(&runtime_project("node-dev-runtime-line", ""));
}

/// A Node view beside a static mount is still a Node boot: the static mount does not
/// change what runs, so the line still names `node`.
#[test]
fn a_node_view_beside_static_mounts_still_names_node_on_the_runtime_line() {
    let dir = runtime_project(
        "node-dev-runtime-static",
        "static \"/assets\" {\n    root \"public\"\n}\n\n",
    );
    blastit_testkit::fs::create_dirs(&dir.join("public")).expect("the static root");
    fs::write(dir.join("public/hello.txt"), "static\n").expect("the static file");
    assert_runtime_names_node(&dir);
}

/// The inotify watches a process holds, from `/proc/<pid>/fdinfo`: every inotify
/// descriptor lists one `inotify wd:` line per watch it has.
fn inotify_watches(pid: u32) -> usize {
    fs::read_dir(format!("/proc/{pid}/fdinfo"))
        .expect("the view's fdinfo")
        .flatten()
        .filter_map(|entry| fs::read_to_string(entry.path()).ok())
        .map(|text| {
            text.lines()
                .filter(|l| l.starts_with("inotify wd:"))
                .count()
        })
        .sum()
}

/// The `Seccomp:` mode of a process, from `/proc/<pid>/status` (`2` is the filter).
fn seccomp_mode(pid: u32) -> String {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).expect("the view's status");
    status
        .lines()
        .find_map(|l| l.strip_prefix("Seccomp:"))
        .map(|mode| mode.trim().to_owned())
        .unwrap_or_default()
}

/// The census: a Vite view under an edit cycle, with the `View` filter on. Each save
/// is one reload naming the file, the same process answers every round, no SIGSYS
/// (a SIGSYS kills the view, which would show as an exit and a new pid), and the
/// inotify watches Vite holds under `watch: null` do not disturb the fanotify group.
#[test]
fn sveltekit_edit_cycle_under_the_view_filter_is_sigsys_free_and_reports_each_save() {
    for_each_node("sveltekit", "sveltekit-census", |boot, line| {
        let pid = view_pid(boot);
        assert_eq!(boot.get("/hot").body, "hot-js-v1", "{line}");
        assert_eq!(seccomp_mode(pid), "2", "{line}: the View filter is on");
        settle();
        // Census: how many inotify watches the view holds, read before the cycle.
        let watches = inotify_watches(pid);
        eprintln!("census {line}: view {pid} holds {watches} inotify watches");

        for round in 1..=3 {
            fs::write(
                boot.project.join("src/lib/hot.js"),
                format!("export const HOT_VERSION = 'hot-js-round-{round}';\n"),
            )
            .expect("save hot.js");
            await_body(boot, "/hot", &format!("hot-js-round-{round}"), line);
            boot.await_log_with(
                Duration::from_secs(10),
                line,
                &format!("save {round} never reloaded"),
                |_| reloads_of(boot, "src/lib/hot.js").len() >= round,
                || sleep(Duration::from_millis(100)),
            );
            assert_eq!(view_pid(boot), pid, "{line}: round {round} kept the view");
            assert_eq!(seccomp_mode(pid), "2", "{line}: round {round} filter on");
        }

        // Past the quiet window, nothing else is coming: each save made one reload.
        sleep(Duration::from_millis(400));
        assert_eq!(
            reloads_of(boot, "src/lib/hot.js").len(),
            3,
            "{line}: one reload per save"
        );
        assert!(
            events_named(boot, "process.exited").is_empty(),
            "{line}: no view exited (a SIGSYS would be one):\n{}",
            boot.log()
        );
        assert!(
            !boot.log().contains("SIGSYS") && !boot.log().contains("Bad system call"),
            "{line}: no SIGSYS in the view's stderr:\n{}",
            boot.log()
        );
    });
}
