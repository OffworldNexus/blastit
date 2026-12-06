//! The `blastit dev` boots every Node leg shares: the Nodes under test, a boot that
//! stops on drop, and the request a Node leg writes to it.
//!
//! Node resolution is the one `ADR-0018` §4 names: `BLASTIT_NODE` names the one Node,
//! otherwise the newest `~/.nvm` install of each tested major, otherwise `node` on
//! `PATH`, and a Node under 22 is refused by name. The project copies a leg boots are
//! made in `node_app.rs` and re-exported here. The wire is `views.rs` (`round_trip`,
//! `parse`, `dechunk`); what this module adds is the request a Node leg writes: a
//! `Host` that names the boot's port, because SvelteKit's form-origin check compares
//! the `Origin` with that URL, and a chunked body framed on the wire when a leg asks
//! for it. A boot that lost its port to another process retries on a fresh one
//! (`ports.rs`, `boot_on_free_port`).

#![allow(dead_code)] // each suite uses its own subset of these helpers

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use crate::ports::{boot_on_free_port, lost_the_port};
use crate::views::{self, Response};

/// Directory creation with an explicit mode (see `mkdir.rs`).
#[path = "mkdir.rs"]
#[allow(clippy::duplicate_mod, dead_code)]
mod mkdir;

/// The project copies (`node_app.rs`).
#[path = "node_app.rs"]
mod node_app;

// Each suite re-uses a different subset of these (the websocket legs use `prepared_app`
// and `plain_project`; the dev and prod legs use `Served`), so each may be unused.
#[allow(unused_imports)]
#[cfg(any(feature = "python", feature = "php"))]
pub use node_app::plain_project;
#[allow(unused_imports)]
#[cfg(feature = "node")]
pub use node_app::{APPS, Served, copy_tree, prepared_app, prepared_served};

/// The binary cargo built for the suite that includes this module.
pub const BINARY: &str = env!("CARGO_BIN_EXE_blastit");

/// How long one request of a Node leg may wait for its answer. A first answer can
/// wait out a cold start of the app, so this is longer than the shared client's.
pub const READ: Duration = Duration::from_secs(60);

/// The Node majors the legs are tested on (`ADR-0018` §4).
#[cfg(feature = "node")]
const TESTED_MAJORS: [u32; 3] = [22, 24, 26];

/// One Node the legs run on: its path and the version `node --version` names.
#[cfg(feature = "node")]
pub struct NodeUnderTest {
    pub version: String,
    pub path: PathBuf,
}

/// The Nodes the legs run on, in order (see the module doc).
#[cfg(feature = "node")]
pub fn nodes_under_test() -> Vec<NodeUnderTest> {
    if let Some(explicit) = std::env::var_os("BLASTIT_NODE") {
        return vec![probe_node(Path::new(&explicit), "BLASTIT_NODE")];
    }
    let mut nvm = Vec::new();
    if let Some(home) = std::env::var_os("HOME") {
        for major in TESTED_MAJORS {
            let root = Path::new(&home).join(".nvm/versions/node");
            if let Some(path) = newest_nvm_install(&root, major) {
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

#[cfg(feature = "node")]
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

#[cfg(feature = "node")]
fn node_on_path() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join("node"))
        .find(|candidate| candidate.is_file())
}

/// Runs `node --version` on `path` and refuses anything under Node 22. `origin` is
/// where the path came from, for the message.
#[cfg(feature = "node")]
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

/// A directory under this run's target temp dir.
fn target_tmp(sub: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(sub)
}

/// Runs `body` against a `blastit dev` boot of one fresh project on each Node under
/// test, one boot at a time. The project is prepared once and shared by the boots.
#[cfg(feature = "node")]
pub fn for_each_node(
    fixture: &str,
    test: &str,
    blastfile: &str,
    files: &[(&str, &str)],
    body: impl Fn(&Boot, &NodeUnderTest),
) {
    for_each_node_env(fixture, test, blastfile, files, &[], body);
}

/// [`for_each_node`] with `extra` added to each boot's environment, such as the
/// `BLASTIT_FRAME_MAX` a malformed-traffic leg sets.
#[cfg(feature = "node")]
pub fn for_each_node_env(
    fixture: &str,
    test: &str,
    blastfile: &str,
    files: &[(&str, &str)],
    extra: &[(&str, &str)],
    body: impl Fn(&Boot, &NodeUnderTest),
) {
    let nodes = nodes_under_test();
    let project = prepared_app(fixture, test, &nodes[0], blastfile, files);
    for node in &nodes {
        let tag = format!("{test}-{}", node.version);
        let mut env = vec![("BLASTIT_NODE", node.path.display().to_string())];
        env.extend(
            extra
                .iter()
                .map(|(name, value)| (*name, (*value).to_owned())),
        );
        let boot = Boot::start(&project, &tag, &env);
        body(&boot, node);
    }
}

/// One Node leg's app: what it is, how it is prepared, and what its boots add to
/// `BLASTIT_NODE`.
#[cfg(feature = "node")]
pub struct Leg<'a> {
    /// The app's directory name under `e2e/apps/node`.
    pub app: &'a str,
    /// The test's name: it names the app's copy and the boots' logs.
    pub test: &'a str,
    /// How the project is prepared (see [`Served`]).
    pub served: Served,
    /// Extra environment on each boot, such as the dev legs' test credential.
    pub env: &'a [(&'a str, &'a str)],
    /// The serve path (the production SvelteKit leg): `Some(line)` drops the project's
    /// Vite config, so `bind` picks the built handler, and each boot waits until its
    /// log names `line`, the line a view writes before it serves.
    pub serve: Option<&'a str>,
}

/// Runs `body` against a boot of `leg`'s app on each Node under test, one boot at a
/// time. `restore` runs on the project before each boot (the dev legs put their
/// fixture back between boots, when no watcher is live). The project is prepared
/// once and shared by the boots.
#[cfg(feature = "node")]
pub fn for_each_leg(leg: &Leg, restore: impl Fn(&Path), body: impl Fn(&Boot, &str)) {
    let nodes = nodes_under_test();
    let project = prepared_served(leg.served, leg.app, leg.test, &nodes[0]);
    if leg.serve.is_some() {
        fs::remove_file(project.join("vite.config.js"))
            .expect("drop the Vite config: this leg is the serve path");
    }
    for node in &nodes {
        let tag = format!("{}-{}-{}", leg.app, leg.test, node.version);
        restore(&project);
        let mut env = vec![("BLASTIT_NODE", node.path.display().to_string())];
        env.extend(
            leg.env
                .iter()
                .map(|(name, value)| (*name, (*value).to_owned())),
        );
        let boot = Boot::start(&project, &tag, &env);
        if let Some(line) = leg.serve {
            await_log(&boot, line);
        }
        // The boot is torn down when `boot` drops, before the next Node starts.
        body(&boot, &node.version);
    }
}

/// Waits (bounded) until the boot's log names `needle`: a view writes its boot line
/// before it serves, but the line reaches the boot's log a moment later.
pub fn await_log(boot: &Boot, needle: &str) {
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

/// A running `blastit dev` on one project, stopped on drop.
pub struct Boot {
    child: Child,
    pub port: u16,
    /// The boot's own log directory (stdout and stderr, for a failure's message).
    pub dir: PathBuf,
    /// The project directory the boot runs in: the root a view starts in.
    #[cfg(feature = "node")]
    pub project: PathBuf,
}

impl Boot {
    /// Starts `blastit dev` in `project` with `env` added to a scrubbed environment,
    /// and waits until `GET /` answers. `env` is where a leg sets `BLASTIT_NODE`,
    /// `BLASTIT_PYTHON`, `BLASTIT_FRAME_MAX` or a credential.
    pub fn start(project: &Path, tag: &str, env: &[(&str, String)]) -> Self {
        Self::start_with(project, tag, env, &[], "/")
    }

    /// [`Boot::start`] with extra command-line `args` (such as `--learn`), waiting
    /// until `GET ready` answers, so a leg can wait on a path its own routes serve.
    pub fn start_with(
        project: &Path,
        tag: &str,
        env: &[(&str, String)],
        args: &[&str],
        ready: &str,
    ) -> Self {
        Self::start_first(project, tag, env, args, ready).0
    }

    /// [`Boot::start_with`] that also returns the answer to `GET ready`: the first
    /// request of the leg, which a cold-start leg needs answered by the app itself.
    ///
    /// The port is taken by [`boot_on_free_port`]: a boot that lost it to another
    /// process retries on a fresh one, and any other early exit panics with its log.
    pub fn start_first(
        project: &Path,
        tag: &str,
        env: &[(&str, String)],
        args: &[&str],
        ready: &str,
    ) -> (Self, Response) {
        boot_on_free_port(
            |port| Self::try_start(project, tag, env, args, ready, port),
            |booted: &Result<(Self, Response), String>| {
                booted.as_ref().is_err_and(|text| lost_the_port(text))
            },
        )
        .unwrap_or_else(|text| panic!("{text}"))
    }

    /// One boot on `port`. `Err` is the boot's exit, with its log, when it ended
    /// before it answered `ready`.
    fn try_start(
        project: &Path,
        tag: &str,
        env: &[(&str, String)],
        args: &[&str],
        ready: &str,
        port: u16,
    ) -> Result<(Self, Response), String> {
        let dir = target_tmp("node-boots").join(format!("{tag}-{port}"));
        mkdir::create_private_dirs(&dir).expect("boot log directory");
        let stdout = File::create(dir.join("stdout.txt")).expect("stdout log");
        let stderr = File::create(dir.join("stderr.txt")).expect("stderr log");
        let mut command = Command::new(BINARY);
        command
            .arg("dev")
            .arg("--port")
            .arg(port.to_string())
            .args(args)
            .current_dir(project)
            .env_clear()
            .env("PATH", "/usr/local/bin:/usr/bin:/bin")
            .env("HOME", std::env::var_os("HOME").unwrap_or_default())
            .env("BLASTIT_MEM_HIGH_WATERMARK", "100")
            .env("BLASTIT_LOG_FORMAT", "json")
            .stdin(Stdio::null())
            .stdout(stdout)
            .stderr(stderr);
        for (name, value) in env {
            command.env(name, value);
        }
        if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") {
            command.env("XDG_RUNTIME_DIR", runtime);
        }
        let child = command.spawn().expect("spawn blastit dev");
        let mut boot = Self {
            child,
            port,
            dir,
            #[cfg(feature = "node")]
            project: project.to_path_buf(),
        };
        let first = boot.wait_until_answering(ready)?;
        Ok((boot, first))
    }

    /// Polls `GET path` (bounded) until any answer arrives, and returns that answer.
    /// `Err` names the boot's exit and its log when the process ends first.
    fn wait_until_answering(&mut self, path: &str) -> Result<Response, String> {
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            if let Ok(Some(status)) = self.child.try_wait() {
                return Err(format!(
                    "blastit dev exited ({status}) before serving:\n{}",
                    self.log()
                ));
            }
            if let Some(reply) = send(self.port, "GET", path, &[], None, READ) {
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

    /// The boot's stdout and stderr, for a failure's message.
    pub fn log(&self) -> String {
        let read = |name: &str| fs::read_to_string(self.dir.join(name)).unwrap_or_default();
        format!(
            "--- stdout\n{}--- stderr\n{}",
            read("stdout.txt"),
            read("stderr.txt")
        )
    }

    /// `GET path`, which must answer at all.
    pub fn get(&self, path: &str) -> Response {
        self.request("GET", path, &[], None)
    }

    /// One request, which must answer at all. `headers` are the caller's; a
    /// `Transfer-Encoding: chunked` header frames `body` on the wire.
    pub fn request(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
    ) -> Response {
        send(self.port, method, path, headers, body, READ)
            .unwrap_or_else(|| panic!("no answer for {method} {path}:\n{}", self.log()))
    }

    /// `GET path` on a `read` timeout, or `None` while the boot does not answer. A
    /// poll that may land on a request the reload lost (#318) gives up after `read`
    /// and is retried by the caller.
    pub fn try_get(&self, path: &str, read: Duration) -> Option<Response> {
        send(self.port, "GET", path, &[], None, read)
    }

    /// The `Origin` a browser would send for this boot's own URL.
    pub fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// `GET path`, which must answer `200` with a JSON body.
    #[cfg(feature = "node")]
    pub fn json(&self, path: &str) -> serde_json::Value {
        let reply = self.get(path);
        assert_eq!(reply.status, 200, "GET {path}:\n{}", self.log());
        serde_json::from_str(&reply.body)
            .unwrap_or_else(|err| panic!("GET {path} is not JSON ({err}): {}", reply.body))
    }

    /// Polls `GET path` (bounded) until its JSON body is `want`, then returns it.
    #[cfg(feature = "node")]
    pub fn await_json(&self, path: &str, want: &serde_json::Value) -> serde_json::Value {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let got = self.json(path);
            if &got == want {
                return got;
            }
            assert!(
                Instant::now() < deadline,
                "GET {path} never showed {want} (last {got}):\n{}",
                self.log()
            );
            sleep(Duration::from_millis(200));
        }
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

/// One request a Node leg writes on a fresh connection: `Host` names the boot's own
/// port, and a body with a `Transfer-Encoding: chunked` header is framed as a client
/// sends it. `None` while the boot does not answer, which is how a starting boot looks.
fn send(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
    read: Duration,
) -> Option<Response> {
    let mut head =
        format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    let chunked = headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("transfer-encoding"));
    let framed = match body {
        None => {
            head.push_str("\r\n");
            Vec::new()
        }
        Some(data) if chunked => {
            head.push_str("\r\n");
            chunk(data)
        }
        Some(data) => {
            head.push_str(&format!("Content-Length: {}\r\n\r\n", data.len()));
            data.to_vec()
        }
    };
    let mut wire = head.into_bytes();
    wire.extend_from_slice(&framed);
    views::round_trip(port, &wire, read)
}

/// The body as one chunk, then the last chunk.
fn chunk(data: &[u8]) -> Vec<u8> {
    let mut out = format!("{:x}\r\n", data.len()).into_bytes();
    out.extend_from_slice(data);
    out.extend_from_slice(b"\r\n0\r\n\r\n");
    out
}
