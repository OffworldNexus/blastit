#![allow(clippy::unwrap_used, clippy::expect_used)]
// The Node legs drive the `node` view; a build without it has nothing to boot.
#![cfg(feature = "node")]
//! `ADR-0018` through the real `blastit` binary, on Node 22, 24 and 26.
//!
//! Each leg boots `blastit dev` on one of the three fixture apps in
//! `e2e/apps/node/` and talks to it over a real loopback socket. Production
//! `blastit` needs root (`e2e_node_refusals.rs` and `common/deployment.rs` say
//! why), so the single-uid simulation is the leg that runs unprivileged here; it
//! takes the same Node path as production (the pinned `node`, the bootstrap, the
//! `view.chan` frames, the facades), and skips only the prebuilt freshness check.
//!
//! What the legs prove:
//!
//! * `F1`: a view starts in the project root (`process.cwd()`).
//! * `F2`: the React Router handler answers `GET /` with `200`.
//! * `F5`: an `adapter-node` form POST passes SvelteKit's CSRF origin check, and a
//!   foreign `Origin` is refused, so the check is the one that runs.
//! * `F6`: a POST body reaches `adapter-node` and Hono whole, with a
//!   `Content-Length` and with a chunked request; a 2 MiB response streams.
//! * the denied paths: a traversal spelling is not served a file, a throwing
//!   handler is a `500` with no detail, and no `BLASTIT_*`/`NODE_*` name reaches
//!   the application.
//!
//! The apps are built into `CARGO_TARGET_TMPDIR` (`npm ci`, then `npm run build`
//! where the app has one), so the checkout is never written to. The legs need the
//! Node the legs run on is `BLASTIT_NODE` when set, otherwise the three `~/.nvm` lines
//! (22, 24 and 26), otherwise `node` on `PATH`; a host with none of these fails the
//! legs, naming the fix (see [`nodes_under_test`]). The native shim is `make node-shim`,
//! which `make rs-test` builds first.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

/// The loopback ports every boot here takes.
#[path = "common/ports.rs"]
mod ports;

use ports::{boot_on_free_port, lost_the_port};

const BINARY: &str = env!("CARGO_BIN_EXE_blastit");
const APPS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../e2e/apps/node");

/// The Node majors the gate is tested on (`ADR-0018` §4).
const TESTED_MAJORS: [u32; 3] = [22, 24, 26];

/// One Node the legs run on: its path and the version `node --version` names.
struct NodeUnderTest {
    version: String,
    path: PathBuf,
}

/// The Nodes the legs run on, in order. `BLASTIT_NODE` names the one Node a run
/// uses (a CI job provides one). Otherwise the newest `~/.nvm` install of each tested
/// major, or, when `~/.nvm` lacks one, the `node` on `PATH`. A host with neither
/// fails closed, naming both ways out.
fn nodes_under_test() -> Vec<NodeUnderTest> {
    if let Some(explicit) = std::env::var_os("BLASTIT_NODE") {
        return vec![probe_node(Path::new(&explicit), "BLASTIT_NODE")];
    }
    let mut nvm = Vec::new();
    if let Some(home) = std::env::var_os("HOME") {
        for major in TESTED_MAJORS {
            if let Some(path) =
                newest_nvm_install(&Path::new(&home).join(".nvm/versions/node"), major)
            {
                nvm.push(path);
            }
        }
    }
    if nvm.len() == TESTED_MAJORS.len() {
        return nvm.iter().map(|path| probe_node(path, "~/.nvm")).collect();
    }
    if let Some(path) = node_on_path() {
        return vec![probe_node(&path, "PATH")];
    }
    panic!(
        "no Node 22 or newer for the legs: set BLASTIT_NODE to a Node 22+ binary, or install \
         Node 22, 24 and 26 with nvm (`nvm install 22 && nvm install 24 && nvm install 26`)"
    );
}

/// The newest `~/.nvm` install of `major` with a `node` binary, if there is one.
fn newest_nvm_install(root: &Path, major: u32) -> Option<PathBuf> {
    let prefix = format!("v{major}.");
    let mut found: Vec<PathBuf> = fs::read_dir(root)
        .ok()?
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
        .map(|entry| entry.path().join("bin/node"))
        .filter(|path| path.is_file())
        .collect();
    found.sort();
    found.pop()
}

fn node_on_path() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join("node"))
        .find(|candidate| candidate.is_file())
}

/// Runs `node --version` on `path` and refuses anything under Node 22. `origin` is
/// where the path came from, for the message.
fn probe_node(path: &Path, origin: &str) -> NodeUnderTest {
    let output = Command::new(path)
        .arg("--version")
        .output()
        .unwrap_or_else(|err| panic!("run {} --version ({origin}): {err}", path.display()));
    let version = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let major = version
        .strip_prefix('v')
        .and_then(|rest| rest.split('.').next())
        .and_then(|major| major.parse::<u32>().ok());
    assert!(
        major.is_some_and(|major| major >= 22),
        "{origin}: {} reports {version:?}; the legs need Node 22 or newer",
        path.display()
    );
    NodeUnderTest {
        version,
        path: path.to_path_buf(),
    }
}

/// The directory a built app lives in for one test: a fresh copy of its source,
/// installed and built for this run. Each test owns its own copy, so tests never
/// share a build.
fn prepared_app(app: &str, test: &str, node: &NodeUnderTest) -> PathBuf {
    let dest = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("node-apps")
        .join(format!("{app}-{test}"));
    let bin = node.path.parent().expect("node has a bin directory");
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let source = Path::new(APPS).join(app);
    match app {
        "react-router" => prepare_react_router(&dest, &source, &path),
        _ => {
            // A fresh copy, installed and built for this run: a leftover from an
            // earlier run (CI's cache restores `target/`) is never reused, so an
            // incomplete `node_modules` cannot survive into the boot.
            if let Err(err) = fs::remove_dir_all(&dest) {
                assert!(
                    err.kind() == std::io::ErrorKind::NotFound,
                    "remove {}: {err}",
                    dest.display()
                );
            }
            copy_tree(&source, &dest);
            npm(&dest, &path, &["ci", "--no-audit", "--no-fund"]);
            // The SvelteKit build is `npm run build` (`vite build`, adapter-node);
            // the Hono app has no build, and its file is its own entry.
            if dest.join("vite.config.js").is_file() {
                npm(&dest, &path, &["run", "build"]);
            }
            // The pins refuse a group- or other-writable entry (`ADR-0018` §4): a
            // file written under a `002` umask is `0664`, so the entry is `0644`.
            for entry in ["build/handler.js", "handler.mjs"] {
                if dest.join(entry).is_file() {
                    fs::set_permissions(dest.join(entry), fs::Permissions::from_mode(0o644))
                        .expect("entry mode");
                }
            }
        }
    }
    dest
}

/// The official scaffold, its own dependencies and build, and the docs' handler.
/// The scaffold is kept only while its build and its `node_modules` are both
/// present; a leftover missing either is rebuilt from nothing.
fn prepare_react_router(dest: &Path, source: &Path, path: &str) {
    let ready = dest.join("build/server/index.js").is_file() && dest.join("node_modules").is_dir();
    if !ready {
        let _ = fs::remove_dir_all(dest);
        let parent = dest.parent().expect("a parent directory");
        fs::create_dir_all(parent).expect("create the app directory");
        let status = Command::new("npx")
            .env("PATH", path)
            .current_dir(parent)
            .args([
                "--yes",
                "create-react-router@8.5.3",
                dest.file_name().unwrap().to_str().unwrap(),
                "--yes",
                "--no-install",
                "--no-git-init",
                "--no-agent-skills",
                "--package-manager",
                "npm",
            ])
            .status()
            .expect("run npx create-react-router");
        assert!(status.success(), "create-react-router failed");
        npm(dest, path, &["install", "--no-audit", "--no-fund"]);
        npm(dest, path, &["run", "build"]);
    }
    fs::create_dir_all(dest.join("server")).expect("server directory");
    fs::copy(source.join("handler.mjs"), dest.join("server/handler.mjs")).expect("copy handler");
    fs::copy(source.join("Blastfile"), dest.join("Blastfile")).expect("copy Blastfile");
    // The pins refuse a group- or other-writable entry (`ADR-0018` §4): a build made
    // under a `002` umask is `0664`, so the entry is set to `0644` here.
    fs::set_permissions(
        dest.join("server/handler.mjs"),
        fs::Permissions::from_mode(0o644),
    )
    .expect("entry mode");
}

fn npm(dir: &Path, path: &str, args: &[&str]) {
    let status = Command::new("npm")
        .env("PATH", path)
        .current_dir(dir)
        .args(args)
        .status()
        .expect("run npm");
    assert!(status.success(), "npm {args:?} failed in {}", dir.display());
}

/// Copies an app's sources, leaving out what a build or an install produces.
fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("create the copy");
    for entry in fs::read_dir(from).expect("read the app source") {
        let entry = entry.expect("read an entry");
        let name = entry.file_name();
        if name == "node_modules" || name == "build" {
            continue;
        }
        let target = to.join(&name);
        if entry.file_type().expect("entry type").is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).expect("copy a source file");
            fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).expect("source mode");
        }
    }
}

/// A running `blastit dev` on one app, stopped on drop.
struct Boot {
    child: Child,
    port: u16,
    /// The boot's own log directory (stdout and stderr, for a failure's message).
    dir: PathBuf,
    /// The app directory the boot runs in: the project root a view starts in.
    project: PathBuf,
}

impl Boot {
    /// Starts `blastit dev` on a free port, on a fresh one while the boot lost
    /// that port to another process. Any other exit before serving panics.
    fn start(app_dir: &Path, node: &Path, tag: &str) -> Self {
        boot_on_free_port(
            |port| Self::try_start(app_dir, node, tag, port),
            |booted: &Result<Self, String>| booted.as_ref().is_err_and(|text| lost_the_port(text)),
        )
        .unwrap_or_else(|text| panic!("{text}"))
    }

    /// One boot on `port`. `Err` is the boot's exit, with its log, when it ended
    /// before it answered.
    fn try_start(app_dir: &Path, node: &Path, tag: &str, port: u16) -> Result<Self, String> {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join("node-boots")
            .join(format!("{tag}-{port}"));
        fs::create_dir_all(&dir).expect("boot log directory");
        let stdout = File::create(dir.join("stdout.txt")).expect("stdout log");
        let stderr = File::create(dir.join("stderr.txt")).expect("stderr log");
        let mut command = Command::new(BINARY);
        command
            .arg("dev")
            .arg("--port")
            .arg(port.to_string())
            .current_dir(app_dir)
            .env_clear()
            .env("PATH", "/usr/local/bin:/usr/bin:/bin")
            .env("HOME", std::env::var_os("HOME").unwrap_or_default())
            .env("BLASTIT_NODE", node)
            .env("BLASTIT_MEM_HIGH_WATERMARK", "100")
            .stdin(Stdio::null())
            .stdout(stdout)
            .stderr(stderr);
        if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") {
            command.env("XDG_RUNTIME_DIR", runtime);
        }
        let child = command.spawn().expect("spawn blastit dev");
        let mut boot = Self {
            child,
            port,
            dir,
            project: app_dir.to_path_buf(),
        };
        boot.wait_until_answering()?;
        Ok(boot)
    }

    /// Polls `GET /` until any answer arrives. `Err` names the boot's exit and
    /// its log when the process ends first.
    fn wait_until_answering(&mut self) -> Result<(), String> {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            if let Ok(Some(status)) = self.child.try_wait() {
                return Err(format!(
                    "blastit dev exited ({status}) before serving:\n{}",
                    self.log()
                ));
            }
            if send(self.port, "GET", "/", &[], None).is_some() {
                return Ok(());
            }
            assert!(
                Instant::now() < deadline,
                "blastit dev never answered:\n{}",
                self.log()
            );
            sleep(Duration::from_millis(200));
        }
    }

    fn log(&self) -> String {
        let read = |name: &str| fs::read_to_string(self.dir.join(name)).unwrap_or_default();
        format!(
            "--- stdout\n{}--- stderr\n{}",
            read("stdout.txt"),
            read("stderr.txt")
        )
    }

    fn get(&self, path: &str) -> Reply {
        self.request("GET", path, &[], None)
    }

    fn request(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
    ) -> Reply {
        send(self.port, method, path, headers, body)
            .unwrap_or_else(|| panic!("no answer for {method} {path}:\n{}", self.log()))
    }

    /// The `Origin` a browser would send for this boot's own URL.
    fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

impl Drop for Boot {
    fn drop(&mut self) {
        // SIGTERM first: `blastit dev` stops its views and removes its runtime root.
        let _ = Command::new("kill")
            .arg("-TERM")
            .arg(self.child.id().to_string())
            .status();
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            sleep(Duration::from_millis(100));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A parsed HTTP/1.1 response. A chunked body is decoded.
struct Reply {
    status: u16,
    body: Vec<u8>,
}

impl Reply {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// One request on a fresh connection: `Connection: close`, read to end of stream.
///
/// `None` is a connection that could not be made, which is how a boot that is
/// still starting looks.
fn send(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
) -> Option<Reply> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).ok()?;
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .ok()?;
    let mut head =
        format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    let mut wire = Vec::new();
    match body {
        None => head.push_str("\r\n"),
        Some(data)
            if headers
                .iter()
                .any(|(n, _)| n.eq_ignore_ascii_case("transfer-encoding")) =>
        {
            head.push_str("\r\n");
            wire.extend_from_slice(format!("{:x}\r\n", data.len()).as_bytes());
            wire.extend_from_slice(data);
            wire.extend_from_slice(b"\r\n0\r\n\r\n");
        }
        Some(data) => {
            head.push_str(&format!("Content-Length: {}\r\n\r\n", data.len()));
            wire.extend_from_slice(data);
        }
    }
    let mut request = head.into_bytes();
    request.extend_from_slice(&wire);
    stream.write_all(&request).ok()?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).ok()?;
    parse(&raw)
}

fn parse(raw: &[u8]) -> Option<Reply> {
    let split = raw.windows(4).position(|window| window == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let status = head
        .lines()
        .next()?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()?;
    let rest = &raw[split + 4..];
    let chunked = head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked");
    let body = if chunked {
        dechunk(rest)?
    } else {
        rest.to_vec()
    };
    Some(Reply { status, body })
}

fn dechunk(mut rest: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let line_end = rest.windows(2).position(|window| window == b"\r\n")?;
        let size =
            usize::from_str_radix(std::str::from_utf8(&rest[..line_end]).ok()?.trim(), 16).ok()?;
        rest = &rest[line_end + 2..];
        if size == 0 {
            return Some(out);
        }
        out.extend_from_slice(rest.get(..size)?);
        rest = rest.get(size + 2..)?;
    }
}

/// Runs `body` against a boot of `app` on each Node under test, one boot at a time.
/// The app is built for this test (named by the libtest thread), so no two tests
/// share a build directory and no lock is needed.
fn for_each_node(app: &str, body: impl Fn(&Boot, &str)) {
    let test = std::thread::current().name().unwrap_or("node").to_owned();
    let nodes = nodes_under_test();
    let project = prepared_app(app, &test, &nodes[0]);
    for node in &nodes {
        let tag = format!("{app}-{}-{}", test, node.version);
        let boot = Boot::start(&project, &node.path, &tag);
        // The boot is torn down when `boot` drops, before the next Node starts.
        body(&boot, &node.version);
    }
}

#[test]
fn hono_serves_get_post_and_a_streamed_response_on_every_node_line() {
    for_each_node("hono", |boot, line| {
        let hello = boot.get("/hello");
        assert_eq!(hello.status, 200, "{line}: {}", boot.log());
        assert_eq!(hello.text(), "hello from hono", "{line}");

        let echo = boot.request(
            "POST",
            "/echo",
            &[("Content-Type", "text/plain")],
            Some(b"ping"),
        );
        assert_eq!(echo.status, 200, "{line}: {}", boot.log());
        assert_eq!(
            echo.text(),
            "echo:ping",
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
        assert_eq!(
            chunked.text(),
            "echo:ping",
            "{line}: a chunked POST body arrived whole"
        );

        let big = boot.get("/big");
        assert_eq!(big.status, 200, "{line}");
        assert_eq!(
            big.body.len(),
            2 * 1024 * 1024,
            "{line}: the stream completed"
        );
        assert!(
            big.body.iter().all(|byte| *byte == b'a'),
            "{line}: every byte arrived"
        );
    });
}

#[test]
fn hono_runs_in_the_project_root_and_sees_no_blastit_or_node_variable() {
    for_each_node("hono", |boot, line| {
        let cwd = boot.get("/cwd");
        assert_eq!(cwd.status, 200, "{line}");
        let expected = fs::canonicalize(&boot.project).expect("the app directory");
        assert_eq!(
            fs::canonicalize(cwd.text().trim()).expect("the reported cwd"),
            expected,
            "{line}: ADR-0018 F1: a view starts in the project root"
        );

        let env = boot.get("/env");
        assert_eq!(
            env.text(),
            "[]",
            "{line}: no BLASTIT_* or NODE_* name reaches the app"
        );
    });
}

#[test]
fn hono_denies_traversal_and_hides_a_throwing_handlers_detail() {
    for_each_node("hono", |boot, line| {
        for path in [
            "/..%2f..%2fetc%2fpasswd",
            "/%2e%2e/%2e%2e/etc/passwd",
            "/..%2fpackage.json",
        ] {
            let reply = boot.get(path);
            assert_ne!(
                reply.status, 200,
                "{line}: {path} is not a file the view serves"
            );
            assert!(
                !reply.text().contains("root:"),
                "{line}: no file content for {path}"
            );
            assert!(
                !reply.text().contains("\"name\""),
                "{line}: no package.json for {path}"
            );
        }

        let boom = boot.get("/boom");
        assert_eq!(boom.status, 500, "{line}: a throwing handler is a 500");
        assert!(
            !boom.text().contains("internal detail"),
            "{line}: the error text never reaches the client"
        );
    });
}

/// Like [`for_each_node`], on the production-shaped project: the built adapter
/// handler with no `vite.config.*` beside it, so `bind` picks `NodeMode::Serve`
/// and the view answers from the built file, as `blastit` does. The leg's
/// assertions are about SvelteKit's production form-origin check, which SvelteKit's
/// own dev server does not enforce (`dev` mirrors `npm run dev` there).
fn for_each_node_serving(app: &str, body: impl Fn(&Boot, &str)) {
    let test = std::thread::current().name().unwrap_or("node").to_owned();
    let nodes = nodes_under_test();
    let project = prepared_app(app, &test, &nodes[0]);
    fs::remove_file(project.join("vite.config.js"))
        .expect("drop the Vite config: this leg is the serve path");
    for node in &nodes {
        let tag = format!("{app}-{}-{}", test, node.version);
        let boot = Boot::start(&project, &node.path, &tag);
        await_log(&boot, "serving the handler export");
        body(&boot, &node.version);
    }
}

/// Waits (bounded) until the boot's log names `needle`: the view writes its boot
/// line before it serves, but the line reaches the boot's log a moment later.
fn await_log(boot: &Boot, needle: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !boot.log().contains(needle) {
        assert!(
            Instant::now() < deadline,
            "the boot never logged {needle:?}:\n{}",
            boot.log()
        );
        sleep(Duration::from_millis(100));
    }
}

#[test]
fn sveltekit_adapter_node_form_post_passes_the_csrf_origin_check() {
    for_each_node_serving("sveltekit", |boot, line| {
        let hello = boot.get("/hello");
        assert_eq!(hello.status, 200, "{line}: {}", boot.log());
        assert_eq!(hello.text(), "hello from sveltekit", "{line}");

        let echo = boot.request(
            "POST",
            "/echo",
            // `text/plain` is a form content type, so SvelteKit's CSRF check applies to
            // it too; JSON is not, and this leg is about the body reaching the adapter.
            &[("Content-Type", "application/json")],
            Some(b"ping"),
        );
        assert_eq!(
            echo.text(),
            "echo:ping",
            "{line}: the adapter reads the body"
        );

        // F6: a chunked request body is de-chunked by `http` and reaches the adapter whole.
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
            chunked.text(),
            "echo:ping",
            "{line}: F6: a chunked POST body arrives"
        );

        let origin = boot.origin();
        let form = boot.request(
            "POST",
            "/form",
            &[
                ("Content-Type", "application/x-www-form-urlencoded"),
                ("Origin", &origin),
            ],
            Some(b"name=grace"),
        );
        assert_eq!(
            form.status,
            200,
            "{line}: the same-origin form passes: {}",
            boot.log()
        );
        // The action's result is serialised by SvelteKit (not necessarily as HTML), so
        // the submitted value is what proves the action ran on the posted body.
        assert!(
            form.text().contains("grace"),
            "{line}: the action ran: {}",
            form.text()
        );

        let foreign = boot.request(
            "POST",
            "/form",
            &[
                ("Content-Type", "application/x-www-form-urlencoded"),
                ("Origin", "https://evil.example"),
            ],
            Some(b"name=grace"),
        );
        assert_eq!(
            foreign.status, 403,
            "{line}: SvelteKit's CSRF check still runs"
        );
    });
}

#[test]
fn react_router_answers_get_root_with_200() {
    for_each_node("react-router", |boot, line| {
        let root = boot.get("/");
        assert_eq!(root.status, 200, "{line}: F2: {}", boot.log());
        assert!(root.text().contains("<html"), "{line}: a page is rendered");
    });
}
