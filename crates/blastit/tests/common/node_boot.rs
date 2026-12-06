//! The `blastit dev` boots the websocket legs share: the Nodes under test, one
//! project per test copied from a fixture and installed from its lock, a boot
//! that stops on drop, and plain HTTP reads of the view's own counters.
//!
//! Node resolution is the one `e2e_node_dev.rs` uses (ADR-0018 §4): `BLASTIT_NODE`
//! names the one Node, otherwise the newest `~/.nvm` install of each tested major,
//! otherwise `node` on `PATH`, and a Node under 22 is refused by name. Everything that
//! only the Node legs use is gated `feature = "node"`, so a crate built without Node
//! (the Python and PHP refusals) compiles none of it. The HTTP client and the ports are
//! `views.rs` and `ports.rs`, the suite's shared ones.

use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use crate::ports::{boot_on_ports, free_port, lost_the_port};
use crate::views::{self, Response};

/// Directory creation with an explicit mode (see `mkdir.rs`).
#[path = "mkdir.rs"]
#[allow(clippy::duplicate_mod, dead_code)]
mod mkdir;

/// The binary cargo built for the suite that includes this module.
pub const BINARY: &str = env!("CARGO_BIN_EXE_blastit");
/// The Node majors the legs are tested on (ADR-0018 §4).
#[cfg(feature = "node")]
const TESTED_MAJORS: [u32; 3] = [22, 24, 26];

/// One Node the legs run on: its path and the version `node --version` names.
#[cfg(feature = "node")]
pub struct NodeUnderTest {
    pub version: String,
    pub path: PathBuf,
}

/// The Nodes the legs run on, in order (see the module doc), each probed in place.
/// A leg that runs its Node as root stages a copy first and probes that instead
/// (see [`node_candidates`]).
#[cfg(feature = "node")]
pub fn nodes_under_test() -> Vec<NodeUnderTest> {
    node_candidates()
        .iter()
        .map(|(path, origin)| probe_node(path, origin))
        .collect()
}

/// Where the Nodes the legs run on are, in order, each with the source it was found
/// by. Nothing is executed here: a root leg must stage each copy before it runs one
/// (`deployment.rs`), so the caller's own binary never runs as uid 0.
#[cfg(feature = "node")]
pub fn node_candidates() -> Vec<(PathBuf, &'static str)> {
    if let Some(explicit) = std::env::var_os("BLASTIT_NODE") {
        return vec![(PathBuf::from(explicit), "BLASTIT_NODE")];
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
        return nvm.into_iter().map(|path| (path, "~/.nvm")).collect();
    }
    if let Some(path) = node_on_path() {
        return vec![(path, "PATH")];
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

/// Runs `node --version` on `path` and refuses anything under Node 22. It runs
/// `path` as the caller, so a root leg passes the staged copy, never the user's binary.
#[cfg(feature = "node")]
pub fn probe_node(path: &Path, origin: &str) -> NodeUnderTest {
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

/// `crates/blastit-view-node/tests/fixtures/<name>`.
#[cfg(feature = "node")]
fn fixture_dir(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../blastit-view-node/tests/fixtures")
        .join(name)
}

/// A directory under this run's target temp dir.
fn target_tmp(sub: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(sub)
}

/// A fresh project for one test: the fixture's sources copied in, the `Blastfile`
/// and `files` written over them, and its lock installed with `npm ci`. Nothing is
/// built: `blastit dev` serves from source. A leftover from an earlier run is
/// removed first, so an incomplete `node_modules` never survives into a boot.
#[cfg(feature = "node")]
pub fn prepared_app(
    fixture: &str,
    test: &str,
    node: &NodeUnderTest,
    blastfile: &str,
    files: &[(&str, &str)],
) -> PathBuf {
    let dest = target_tmp("node-ws-apps").join(format!("{fixture}-{test}"));
    remove_tree(&dest);
    copy_tree(&fixture_dir(fixture), &dest);
    write_project(&dest, blastfile, files);
    let bin = node.path.parent().expect("node has a bin directory");
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let status = Command::new("npm")
        .env("PATH", &path)
        .current_dir(&dest)
        .args(["ci", "--no-audit", "--no-fund"])
        .status()
        .expect("run npm ci");
    assert!(status.success(), "npm ci failed in {}", dest.display());
    dest
}

/// A project with no Node dependencies (the Python and PHP legs): its `Blastfile`
/// and `files`, freshly written.
#[cfg(any(feature = "python", feature = "php"))]
pub fn plain_project(test: &str, blastfile: &str, files: &[(&str, &str)]) -> PathBuf {
    let dest = target_tmp("plain-projects").join(test);
    remove_tree(&dest);
    write_project(&dest, blastfile, files);
    dest
}

fn remove_tree(dir: &Path) {
    if let Err(err) = fs::remove_dir_all(dir) {
        assert!(
            err.kind() == std::io::ErrorKind::NotFound,
            "remove {}: {err}",
            dir.display()
        );
    }
}

fn write_project(dir: &Path, blastfile: &str, files: &[(&str, &str)]) {
    mkdir::create_dirs(dir).expect("the project directory");
    let mut all: Vec<(&str, &str)> = vec![("Blastfile", blastfile)];
    all.extend_from_slice(files);
    for (name, body) in all {
        let path = dir.join(name);
        if let Some(parent) = path.parent() {
            mkdir::create_dirs(parent).expect("a project subdirectory");
        }
        fs::write(&path, body).expect("a project file");
        // The pins refuse a group- or other-writable entry (ADR-0018 §4).
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("a file mode");
    }
}

/// Copies a fixture's sources, leaving out what an install produces.
#[cfg(feature = "node")]
fn copy_tree(from: &Path, to: &Path) {
    mkdir::create_dirs(to).expect("create the copy");
    for entry in fs::read_dir(from).expect("read the fixture") {
        let entry = entry.expect("read an entry");
        let name = entry.file_name();
        if name == "node_modules" {
            continue;
        }
        let target = to.join(&name);
        if entry.file_type().expect("entry type").is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).expect("copy a fixture file");
            fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).expect("file mode");
        }
    }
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

/// A running `blastit dev` on one project, stopped on drop.
pub struct Boot {
    child: Child,
    pub port: u16,
    /// The boot's own log directory (stdout and stderr, for a failure's message).
    dir: PathBuf,
    /// The project directory the boot runs in: the root a view starts in. Only the
    /// Node legs edit the project, so only they read it.
    #[cfg(feature = "node")]
    pub project: PathBuf,
}

impl Boot {
    /// Starts `blastit dev` in `project` with `env` added to a scrubbed environment,
    /// and waits until `GET /` answers. `env` is where a leg sets `BLASTIT_NODE`,
    /// `BLASTIT_PYTHON` or `BLASTIT_FRAME_MAX`.
    pub fn start(project: &Path, tag: &str, env: &[(&str, String)]) -> Self {
        Self::start_with(project, tag, env, &[], "/")
    }

    /// [`Boot::start`] with extra command-line `args` (such as `--learn`), waiting
    /// until `GET ready` answers, so a leg can wait on a path its own routes serve.
    ///
    /// The port is [`free_port`]'s. A process outside the suite may bind it before the
    /// child does, and that boot is relaunched on the next port, as `e2e_dev`'s
    /// `Dev::wait` relaunches its own (`ports.rs` documents the window).
    pub fn start_with(
        project: &Path,
        tag: &str,
        env: &[(&str, String)],
        args: &[&str],
        ready: &str,
    ) -> Self {
        Self::start_on_ports(free_port, project, tag, env, args, ready)
    }

    /// [`Boot::start_with`] with the port taken from `choose`, for the first boot and
    /// for each relaunch [`boot_on_ports`] makes. A leg that holds its own first port
    /// (the race test) passes its chooser here.
    pub fn start_on_ports(
        choose: impl FnMut() -> u16,
        project: &Path,
        tag: &str,
        env: &[(&str, String)],
        args: &[&str],
        ready: &str,
    ) -> Self {
        boot_on_ports(
            choose,
            |port| Self::try_start_with(project, tag, env, args, ready, port),
            |booted: &Result<Self, String>| booted.as_ref().is_err_and(|text| lost_the_port(text)),
        )
        .unwrap_or_else(|text| panic!("{text}"))
    }

    /// One boot on `port`, as [`Boot::start_on_ports`]. `Err` is the boot's exit, with
    /// its log, when it ended before it answered `ready` (a lost port is one such exit).
    fn try_start_with(
        project: &Path,
        tag: &str,
        env: &[(&str, String)],
        args: &[&str],
        ready: &str,
        port: u16,
    ) -> Result<Self, String> {
        let dir = target_tmp("node-ws-boots").join(format!("{tag}-{port}"));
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
        boot.wait_until_answering(ready)?;
        Ok(boot)
    }

    /// Polls `GET ready` (bounded) until any answer arrives. `Err` names the boot's exit
    /// and its log when the process ends first.
    fn wait_until_answering(&mut self, ready: &str) -> Result<(), String> {
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            if let Ok(Some(status)) = self.child.try_wait() {
                return Err(format!(
                    "blastit dev exited ({status}) before serving:\n{}",
                    self.log()
                ));
            }
            if views::request(self.port, "GET", ready).is_some() {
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
        views::request(self.port, "GET", path)
            .unwrap_or_else(|| panic!("no answer for GET {path}:\n{}", self.log()))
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

    /// Polls the boot's log (bounded by `within`) until it contains `needle`, then
    /// returns the log. The boot writes its lines asynchronously, so a line about a
    /// refusal the client already saw can land after the client's read: the wait is on
    /// the line itself, never on a fixed delay. `line` names the Node under test in a
    /// failure's message.
    #[cfg(feature = "node")]
    pub fn await_log(&self, needle: &str, within: Duration, line: &str) -> String {
        let deadline = Instant::now() + within;
        loop {
            let log = self.log();
            if log.contains(needle) {
                return log;
            }
            assert!(
                Instant::now() < deadline,
                "{line}: the boot never logged {needle:?}:\n{log}"
            );
            sleep(Duration::from_millis(100));
        }
    }
}

impl Drop for Boot {
    fn drop(&mut self) {
        // A boot that already exited is reaped here and not signalled: its pid may name
        // another process by now (a relaunch drops the boot that lost its port).
        if matches!(self.child.try_wait(), Ok(Some(_))) {
            return;
        }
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
