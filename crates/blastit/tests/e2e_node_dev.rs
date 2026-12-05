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
//! * `F1`: the view starts in the project root, where `svelte.config.js` lives;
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
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

/// The loopback ports every boot here takes.
#[path = "common/ports.rs"]
mod ports;

use ports::{boot_on_free_port, lost_the_port, output_lost_the_port};

const BINARY: &str = env!("CARGO_BIN_EXE_blastit");
const APPS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../e2e/apps/node");
const BOOTSTRAP: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../blastit-view-node/bootstrap/view.mjs"
);
/// The Node majors the legs are tested on (`ADR-0018` §4).
const TESTED_MAJORS: [u32; 3] = [22, 24, 26];
/// The value the legs set on `blastit dev` under a `BLASTIT_` name (stage 0 strips
/// it before any view starts), and write into a `.env` and a file outside the
/// allow-list. No response body may contain it.
const CREDENTIAL: &str = "credential-7f3a9c-do-not-serve";
/// Twice the initial window: the response completes only through `WINDOW`.
const BIG: usize = 2 * 1024 * 1024;
/// A stand-in `vite` that records its own import. The bootstrap must import it in
/// `vite` mode and never in `serve` mode.
const FAKE_VITE: &str = r#"import { writeFileSync } from 'node:fs';
writeFileSync(new URL('../../vite-imported', import.meta.url), 'imported\n');
export async function createServer() {
  const pluginContainer = { buildStart: async () => {} };
  return { middlewares: (req, res, next) => next(), ssrLoadModule: async () => ({}), environments: { client: { pluginContainer } } };
}
"#;

/// One Node the legs run on: its path and the version `node --version` names.
struct NodeUnderTest {
    version: String,
    path: PathBuf,
}

/// The Nodes the legs run on, in order: `BLASTIT_NODE` when set, otherwise the
/// newest `~/.nvm` install of each tested major, otherwise `node` on `PATH`. A
/// host with none of these fails closed, naming both ways out.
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

/// Runs `node --version` on `path` and refuses anything under Node 22.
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

/// One app's project for one test: its sources copied in, with its dependencies
/// installed for this run. A plain app's directory is removed and rebuilt from the
/// fixture every time: a leftover from an earlier run (CI's cache restores `target/`)
/// is never reused, and a failing install panics with npm's own output. React
/// Router's scaffold is kept only while its marker file and `node_modules` are both
/// present. Nothing is built: dev serves from source.
fn prepared_project(app: &str, test: &str, node: &NodeUnderTest) -> PathBuf {
    let dest = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("node-dev-apps")
        .join(format!("{app}-{test}"));
    let bin = node.path.parent().expect("node has a bin directory");
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let source = Path::new(APPS).join(app);
    if app == "react-router" {
        scaffold_react_router(&dest, &source, &path);
    } else {
        if let Err(err) = fs::remove_dir_all(&dest) {
            assert!(
                err.kind() == std::io::ErrorKind::NotFound,
                "remove {}: {err}",
                dest.display()
            );
        }
        copy_tree(&source, &dest);
        npm(&dest, &path, &["ci", "--no-audit", "--no-fund"]);
    }
    // The dotenv file a Vite project's `.env*` deny list must keep off every page.
    fs::write(dest.join(".env"), format!("SECRET={CREDENTIAL}\n")).expect("write .env");
    dest
}

/// The official scaffold, its own dependencies, and this fixture's routes and
/// handler copied over it. No build: `blastit dev` does not need one.
fn scaffold_react_router(dest: &Path, source: &Path, path: &str) {
    let ready = dest.join("app/routes/home.tsx").is_file() && dest.join("node_modules").is_dir();
    if !ready {
        let _ = fs::remove_dir_all(dest);
        let parent = dest.parent().expect("a parent directory");
        fs::create_dir_all(parent).expect("create the app directory");
        let name = dest
            .file_name()
            .and_then(|name| name.to_str())
            .expect("a UTF-8 directory name");
        let status = Command::new("npx")
            .env("PATH", path)
            .current_dir(parent)
            .args([
                "--yes",
                "create-react-router@8.5.3",
                name,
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
    }
    copy_tree(&source.join("app"), &dest.join("app"));
    fs::copy(source.join("Blastfile"), dest.join("Blastfile")).expect("copy Blastfile");
    fs::create_dir_all(dest.join("server")).expect("server directory");
    fs::copy(source.join("handler.mjs"), dest.join("server/handler.mjs")).expect("copy handler");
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

/// Copies an app's sources, leaving out what an install produces.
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

/// A file beside the project, where Vite's allow-list does not reach: it holds
/// the credential, so a leak is visible in any body that carries it.
fn outside_secret(test: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("node-dev-secrets")
        .join(test);
    fs::create_dir_all(&dir).expect("secret directory");
    let file = dir.join("secret.txt");
    fs::write(&file, CREDENTIAL).expect("write the secret");
    file
}

/// A running `blastit dev` on one project, stopped on drop.
struct Boot {
    child: Child,
    port: u16,
    /// The boot's own log directory (stdout and stderr, for a failure's message).
    dir: PathBuf,
    /// The project directory the boot runs in: the root a view starts in.
    project: PathBuf,
}

impl Boot {
    fn start(project: &Path, node: &Path, tag: &str) -> Self {
        Self::start_with(project, node, tag, "/", &[]).0
    }

    /// [`Boot::start`] with more `BLASTIT_*` settings on `blastit dev`, whose first
    /// poll is `first_path`. Also returns that first answer.
    fn start_with(
        project: &Path,
        node: &Path,
        tag: &str,
        first_path: &str,
        settings: &[(&str, &str)],
    ) -> (Self, Reply) {
        boot_on_free_port(
            |port| Self::try_start_with(project, node, tag, first_path, settings, port),
            |booted: &Result<(Self, Reply), String>| {
                booted.as_ref().is_err_and(|text| lost_the_port(text))
            },
        )
        .unwrap_or_else(|text| panic!("{text}"))
    }

    /// One boot on `port`, as [`Boot::start_with`]. `Err` is the boot's exit, with
    /// its log, when it ended before it answered `first_path`.
    fn try_start_with(
        project: &Path,
        node: &Path,
        tag: &str,
        first_path: &str,
        settings: &[(&str, &str)],
        port: u16,
    ) -> Result<(Self, Reply), String> {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join("node-dev-boots")
            .join(format!("{tag}-{port}"));
        fs::create_dir_all(&dir).expect("boot log directory");
        let stdout = File::create(dir.join("stdout.txt")).expect("stdout log");
        let stderr = File::create(dir.join("stderr.txt")).expect("stderr log");
        let child = Command::new(BINARY)
            .arg("dev")
            .arg("--port")
            .arg(port.to_string())
            .current_dir(project)
            .env_clear()
            .env("PATH", "/usr/local/bin:/usr/bin:/bin")
            .env("HOME", std::env::var_os("HOME").unwrap_or_default())
            .env("BLASTIT_NODE", node)
            .env("BLASTIT_MEM_HIGH_WATERMARK", "100")
            .env("BLASTIT_TEST_CREDENTIAL", CREDENTIAL)
            .env("BLASTIT_LOG_FORMAT", "json")
            .envs(settings.iter().copied())
            .stdin(Stdio::null())
            .stdout(stdout)
            .stderr(stderr)
            .spawn()
            .expect("spawn blastit dev");
        let mut boot = Self {
            child,
            port,
            dir,
            project: project.to_path_buf(),
        };
        let first = boot.wait_until_answering(first_path)?;
        Ok((boot, first))
    }

    /// Polls `GET path` until any answer arrives, and returns that answer. `Err`
    /// names the boot's exit and its log when the process ends first.
    fn wait_until_answering(&mut self, path: &str) -> Result<Reply, String> {
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            if let Ok(Some(status)) = self.child.try_wait() {
                return Err(format!(
                    "blastit dev exited ({status}) before serving:\n{}",
                    self.log()
                ));
            }
            if let Some(reply) = send(self.port, "GET", path, &[], None) {
                return Ok(reply);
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
/// `None` is a connection that could not be made, which is how a boot that is
/// still starting looks.
fn send(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
) -> Option<Reply> {
    send_within(port, method, path, headers, body, Duration::from_secs(60))
}

/// [`send`] with a read timeout of `read`: a poll that may land on a request the
/// reload lost (#318) gives up after `read` and is retried by the caller.
fn send_within(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
    read: Duration,
) -> Option<Reply> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).ok()?;
    stream.set_read_timeout(Some(read)).ok()?;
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

/// Runs `body` against a `blastit dev` boot of `app` on each Node under test, one
/// boot at a time. The project is prepared once and shared by the boots.
fn for_each_node(app: &str, test: &str, body: impl Fn(&Boot, &str)) {
    let nodes = nodes_under_test();
    let project = prepared_project(app, test, &nodes[0]);
    for node in &nodes {
        let tag = format!("{app}-{test}-{}", node.version);
        restore_fixture(app, &project);
        let boot = Boot::start(&project, &node.path, &tag);
        body(&boot, &node.version);
    }
}

fn assert_no_credential(reply: &Reply, line: &str, what: &str) {
    assert!(
        !reply.text().contains(CREDENTIAL),
        "{line}: {what} carries the credential"
    );
}

#[test]
fn sveltekit_dev_serves_get_post_and_a_stream_through_vite_on_every_node_line() {
    let secret = outside_secret("sveltekit-dev");
    for_each_node("sveltekit", "sveltekit-dev", |boot, line| {
        let hello = boot.get("/hello");
        assert_eq!(hello.status, 200, "{line}: {}", boot.log());
        assert_eq!(hello.text(), "hello from sveltekit", "{line}");

        let echo = boot.request(
            "POST",
            "/echo",
            &[("Content-Type", "application/json")],
            Some(b"ping"),
        );
        assert_eq!(
            echo.text(),
            "echo:ping",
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
            chunked.text(),
            "echo:ping",
            "{line}: a chunked POST body arrived whole"
        );

        let big = boot.get("/big");
        assert_eq!(big.status, 200, "{line}");
        assert_eq!(big.body.len(), BIG, "{line}: the stream completed");
        assert!(
            big.body.iter().all(|byte| *byte == b'a'),
            "{line}: every byte arrived"
        );

        // A page Vite's SSR plugin renders from source.
        let form = boot.get("/form");
        assert_eq!(form.status, 200, "{line}: {}", boot.log());
        assert!(
            form.text().contains("<form"),
            "{line}: the page is rendered"
        );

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
        assert!(posted.text().contains("grace"), "{line}: the action ran");

        // F1: the view's working directory is the project root.
        let cwd = boot.get("/cwd");
        assert_eq!(cwd.status, 200, "{line}");
        assert_eq!(
            fs::canonicalize(cwd.text().trim()).expect("the reported cwd"),
            fs::canonicalize(&boot.project).expect("the project"),
            "{line}: F1: a view starts in the project root"
        );

        // The environment a page Vite renders: no Blastit name, no credential.
        let env = boot.get("/env");
        assert_eq!(env.status, 200, "{line}: {}", boot.log());
        assert!(
            !env.text().contains("BLASTIT_"),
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
        assert_eq!(hello.text(), "hello from hono", "{line}");

        let echo = boot.request(
            "POST",
            "/echo",
            &[("Content-Type", "text/plain")],
            Some(b"ping"),
        );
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
            "{line}: a chunked POST arrived"
        );

        let big = boot.get("/big");
        assert_eq!(big.body.len(), BIG, "{line}: the stream completed");

        let cwd = boot.get("/cwd");
        assert_eq!(
            fs::canonicalize(cwd.text().trim()).expect("the reported cwd"),
            fs::canonicalize(&boot.project).expect("the project"),
            "{line}: F1: a view starts in the project root"
        );

        let env = boot.get("/env");
        assert_eq!(
            env.text(),
            "[]",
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
        assert!(root.text().contains("<html"), "{line}: a page is rendered");

        let echo = boot.request(
            "POST",
            "/echo",
            &[("Content-Type", "text/plain")],
            Some(b"ping"),
        );
        assert_eq!(echo.text(), "echo:ping", "{line}: the action read the body");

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
    fs::create_dir_all(&dir).expect("the fixture directory");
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

/// Waits for `child` up to `limit`, then kills it. `None` means it had to be killed.
fn wait_or_kill(child: &mut Child, limit: Duration) -> Option<ExitStatus> {
    let deadline = Instant::now() + limit;
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        sleep(Duration::from_millis(50));
    }
}

#[test]
fn serve_mode_never_imports_vite_and_vite_mode_does() {
    let node = nodes_under_test().remove(0);
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("node-dev-vite-probe");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("node_modules/vite")).expect("a fake vite");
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
        // socket, after every import it makes before READY.
        let mut child = Command::new(&node.path)
            .arg("--disable-proto=delete")
            .arg(BOOTSTRAP)
            .arg("--view-fd=999")
            .arg(format!("--shim={}", shim_path().display()))
            .arg(format!("--entry={}", dir.join("server.mjs").display()))
            .arg(format!("--mode={mode}"))
            // The spawn always passes the frame limit; the bootstrap refuses to start without it.
            .arg("--frame-max=1048576")
            .current_dir(&dir)
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(File::create(dir.join(format!("{mode}-stderr.txt"))).expect("stderr log"))
            .spawn()
            .expect("spawn the bootstrap");
        assert!(
            wait_or_kill(&mut child, Duration::from_secs(30)).is_some(),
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
    reply.text().trim().parse().expect("the view's pid")
}

/// Puts the fixture's own sources back into a leg's project copy. It runs between
/// boots, when no watcher is live, so a restore is never a save that a reload sees.
/// React Router's project is scaffolded, and its fixture files are not edited.
fn restore_fixture(app: &str, project: &Path) {
    if app != "react-router" {
        copy_tree(&Path::new(APPS).join(app), project);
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
    fs::create_dir_all(&dir).expect("the long-named directory");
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
    fs::create_dir_all(&route).expect("the route directory");
    fs::write(
        route.join("+server.js"),
        "import { ids } from '$lib/many/index.js';\n\nexport function GET() {\n\treturn new Response(ids.join(','), { headers: { 'content-type': 'text/plain' } });\n}\n",
    )
    .expect("the route");
}

/// A `.env` edit is a cold change: Vite's own restart is off (`watch: null`), so the
/// view restarts on the same URL, as for a config edit.
#[test]
fn sveltekit_env_edits_restart_the_view_on_the_same_url_on_every_node_line() {
    for_each_node("sveltekit", "sveltekit-env", |boot, line| {
        let before = view_pid(boot);
        assert_eq!(boot.get("/hot").text(), "hot-js-v1", "{line}");
        settle();
        fs::write(
            boot.project.join(".env"),
            format!("SECRET={CREDENTIAL}\nEXTRA=1\n"),
        )
        .expect("edit .env");
        let after = await_new_pid(boot, before, ".env", line);
        assert_eq!(
            boot.get("/hot").text(),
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
            boot.get("/many").text(),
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
    fs::create_dir_all(&dir).expect("the quick-start project");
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
    for node in nodes_under_test() {
        let boot = Boot::start(&dir, &node.path, &format!("quick-start-{}", node.version));
        let reply = boot.get("/");
        assert_eq!(reply.status, 200, "{}: {}", node.version, boot.log());
        assert_eq!(reply.text(), "hello from your handler", "{}", node.version);
    }
}

/// `R7` in `dev`: a `node` another uid could write is accepted and served, and the
/// boot says so once, naming the file, its mode and the fix. A reload restarts the
/// view but never repeats the advisory: it is stage 0's, once per boot. The `node`
/// is a copy this test owns; the host's binary is never chmodded.
#[test]
fn dev_serves_a_group_writable_node_and_warns_once_across_a_reload() {
    let node = nodes_under_test().remove(0);
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("node-dev-group-writable");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("the project directory");
    let copy = dir.join("node");
    fs::copy(&node.path, &copy).expect("copy node");
    fs::set_permissions(&copy, fs::Permissions::from_mode(0o775)).expect("chmod the copy");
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

    // The control: the same binary at `0755`, in its own directory, boots with no
    // advisory naming it. The assertion is about that path alone, because the shim
    // and the entry are also pinned, and either may be group-writable on a `002`
    // checkout (the advisory then names them on the same line, which is fine).
    let control_dir = dir.join("control");
    fs::create_dir_all(&control_dir).expect("the control directory");
    let control = control_dir.join("node");
    fs::copy(&node.path, &control).expect("copy node for the control");
    fs::set_permissions(&control, fs::Permissions::from_mode(0o755)).expect("chmod the control");
    let quiet = Boot::start(&dir, &control, "group-control");
    let control_shown = control.display().to_string();
    let named = quiet
        .log()
        .lines()
        .any(|line| line.contains("group- or other-writable") && line.contains(&control_shown));
    assert!(
        !named,
        "a 0755 node gets no advisory naming it:\n{}",
        quiet.log()
    );
    drop(quiet);

    let boot = Boot::start(&dir, &copy, "group-writable");
    let reply = boot.get("/");
    assert_eq!(reply.status, 200, "{}", boot.log());
    assert_eq!(reply.text(), "hello from your handler");

    let advisories = |boot: &Boot| -> Vec<String> {
        boot.log()
            .lines()
            .filter(|line| line.contains("group- or other-writable"))
            .map(str::to_owned)
            .collect()
    };
    let once = advisories(&boot);
    assert_eq!(once.len(), 1, "one advisory per boot:\n{}", boot.log());
    let line = &once[0];
    let shown = copy.display().to_string();
    assert!(line.contains(&shown), "names the file: {line}");
    assert!(line.contains("mode 775"), "names the mode: {line}");
    assert!(
        line.contains(&format!("chmod go-w {shown}")),
        "names the fix: {line}"
    );

    settle();
    let entry = dir.join("handler.mjs");
    let mut edited = fs::read_to_string(&entry).expect("handler.mjs");
    edited.push_str("\n// edited by the test\n");
    fs::write(&entry, edited).expect("edit handler.mjs");
    await_reload(&boot, "handler.mjs", "group-writable");
    sleep(Duration::from_millis(400));
    assert_eq!(
        advisories(&boot).len(),
        1,
        "a reload does not repeat the advisory:\n{}",
        boot.log()
    );
}

/// The app's own start-up work, put before the Hono entry: its `fetch` is exported
/// three seconds after the view starts.
const SLOW_START: &str = "await new Promise((r) => setTimeout(r, 3000));";

/// The Hono fixture in a fresh project, with `prefix` put before its entry.
fn slowed_hono_project(test: &str, node: &NodeUnderTest, prefix: &str) -> PathBuf {
    let project = prepared_project("hono", test, node);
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
    let (boot, first) = Boot::start_with(
        &project,
        &node.path,
        "hono-slow-start",
        "/hello",
        &[("BLASTIT_QUEUE_TIMEOUT", "1s")],
    );
    assert_eq!(first.status, 200, "{}: {}", node.version, boot.log());
    assert_eq!(first.text(), "hello from hono", "{}", node.version);
}

/// `blastit dev` has no first-request bound. With both timeouts at `1s` the
/// production bound for a cold route is `1s`, below the view's three-second
/// start, so production would refuse this request `503`; `dev` waits for the
/// view and the app answers.
#[test]
fn dev_waits_for_a_first_view_that_starts_past_the_production_bound() {
    let node = nodes_under_test().remove(0);
    let project = slowed_hono_project("hono-slow-start-unbounded", &node, SLOW_START);
    let (boot, first) = Boot::start_with(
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
    assert_eq!(first.text(), "hello from hono", "{}", node.version);
}

/// The supervisor absorbs a view's loaded-file report and marks its directory a
/// moment after the request that made it; a save before that is not watched yet.
fn settle() {
    sleep(Duration::from_secs(1));
}

/// Polls `path` (bounded) until its body is `want`, and names the boot's log if not.
fn await_body(boot: &Boot, path: &str, want: &str, line: &str) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(reply) = send(boot.port, "GET", path, &[], None)
            && reply.status == 200
            && reply.text() == want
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
/// its views are gone (`ADR-0014` §4). A request the old scheduler still held
/// then is never answered (#318), so the poll does not start until the scheduler
/// has exited, and each poll has a short read timeout and is retried: a request
/// lost to that race costs one short wait, not the whole deadline.
fn await_new_pid(boot: &Boot, old: u32, file: &str, line: &str) -> u32 {
    await_reload(boot, file, line);
    let cycled = reloads_of(boot, file)
        .last()
        .is_some_and(|reload| matches!(reload["reason"].as_str(), Some("blastfile" | "preload")));
    if cycled {
        await_scheduler_exit(boot, line);
    }
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(reply) =
            send_within(boot.port, "GET", "/pid", &[], None, Duration::from_secs(10))
            && let Ok(pid) = reply.text().trim().parse::<u32>()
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
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let all = events(boot);
        let exited = all
            .iter()
            .rposition(|event| event["event"] == "dev.reload")
            .is_some_and(|reload| {
                all[reload..].iter().any(|event| {
                    event["event"] == "process.exited"
                        && event.get("route").is_none()
                        && (event["signal"] == 15 || event["status"] == 0)
                })
            });
        if exited {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{line}: the reload's scheduler never exited:\n{}",
            boot.log()
        );
        sleep(Duration::from_millis(100));
    }
}

/// Polls (bounded) until a `dev.reload` names `file`.
fn await_reload(boot: &Boot, file: &str, line: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while reloads_of(boot, file).is_empty() {
        assert!(
            Instant::now() < deadline,
            "{line}: no dev.reload names {file}:\n{}",
            boot.log()
        );
        sleep(Duration::from_millis(100));
    }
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
        assert_eq!(boot.get("/hot").text(), "hot-js-v1", "{line}");
        assert!(
            boot.get("/hot-page").text().contains("hot component v1"),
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
        let deadline = Instant::now() + Duration::from_secs(30);
        while !boot.get("/hot-page").text().contains("hot component v2") {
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
        assert_eq!(reload["reason"], "loaded", "{line}");
        assert_eq!(reload["routes"], serde_json::json!(["site"]), "{line}");
        assert_eq!(reloads_of(boot, "Hot.svelte").len(), 1, "{line}: one save");
        // F1: the view still starts in the project root.
        let cwd = boot.get("/cwd");
        assert_eq!(
            fs::canonicalize(cwd.text().trim()).expect("the reported cwd"),
            fs::canonicalize(&boot.project).expect("the project"),
            "{line}: F1"
        );
    });
}

#[test]
fn sveltekit_config_and_package_edits_restart_the_view_on_the_same_url_on_every_node_line() {
    for_each_node("sveltekit", "sveltekit-cold", |boot, line| {
        let before = view_pid(boot);
        assert_eq!(boot.get("/hot").text(), "hot-js-v1", "{line}");
        settle();

        // A cold file: the view restarts, on the same URL.
        let config = boot.project.join("vite.config.js");
        let mut edited = fs::read_to_string(&config).expect("vite.config.js");
        edited.push_str("\n// edited by the test\n");
        fs::write(&config, edited).expect("edit vite.config.js");
        let restarted = await_new_pid(boot, before, "vite.config.js", line);
        assert_eq!(
            boot.get("/hot").text(),
            "hot-js-v1",
            "{line}: the new view serves"
        );
        assert_eq!(reloads_of(boot, "vite.config.js").len(), 1, "{line}");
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
        assert_eq!(
            boot.get("/hot").text(),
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
        assert_eq!(boot.get("/hot").text(), "hot-js-v1", "{line}");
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
            let deadline = Instant::now() + Duration::from_secs(10);
            while reloads_of(boot, "src/lib/hot.js").len() < round {
                assert!(
                    Instant::now() < deadline,
                    "{line}: save {round} never reloaded:\n{}",
                    boot.log()
                );
                sleep(Duration::from_millis(100));
            }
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
