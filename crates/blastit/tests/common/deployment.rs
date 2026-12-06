//! A **deployment** boot of the real `blastit` image, for the §6 legs that only
//! exist under root.
//!
//! `blastit dev` is a single-uid simulation; the production path binds
//! per-view sockets, drops privileges and forks, so its promises (one OS user
//! identity per view, a credential that reaches no worker, a preset that is in
//! force) can only be observed by starting the binary the way an operator does:
//! as root, in a directory no view uid can write.
//!
//! Every leg built on this helper is `#[ignore]`d, so `cargo test` (and
//! `make fast-check`) on a developer machine neither runs nor skips it. The root
//! runner (`make e2e-root`, and CI's `root-only` job) runs them with
//! `--ignored`, and a leg run as non-root there **fails**, naming that command
//! ([`require_root`]). The fixture root is picked by the same probe a
//! deployment's provenance check uses (`blastit::host::facts_of`); a host with no
//! protected directory fails the leg, naming the fact.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::ports::{boot_on_free_port, lost_the_port};
use crate::{ROOT_RUNNER, require_root};

/// The keep-or-remove guard both fixtures end with (see `scratch.rs`).
#[path = "scratch.rs"]
mod scratch;

/// Directory creation with an explicit mode (see `mkdir.rs`).
#[path = "mkdir.rs"]
#[allow(clippy::duplicate_mod, dead_code)]
mod mkdir;

/// How long a boot may take to announce `ready`.
const READY: Duration = Duration::from_secs(30);

/// How long a wait for one event, or for the exit, may take.
const PATIENCE: Duration = Duration::from_secs(30);

/// A counter for unique fixture directories.
static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// A `0755` fixture tree in a directory other uids cannot write.
struct Fixture {
    path: PathBuf,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let mut path = fixture_root();
        path.push(format!(
            "blastit-deploy-{}-{tag}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        mkdir::create_dirs(&path).expect("create the deployment fixture directory");
        // Owned before the mode change: `Drop` releases it (removed on pass, kept on panic).
        let fixture = Self { path };
        fs::set_permissions(&fixture.path, fs::Permissions::from_mode(0o755))
            .expect("make the fixture directory 0755");
        fixture
    }

    /// Writes a file every view uid may read (`0644`).
    fn write(&self, name: &str, contents: &str) -> PathBuf {
        let path = self.path.join(name);
        fs::write(&path, contents).expect("write a fixture file");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644))
            .expect("a world-readable fixture");
        path
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        scratch::release(&self.path, &run_family("blastit-deploy"));
    }
}

/// The name prefix of this run's fixture directories under a shared parent
/// (`/opt` and the like), so the keep cap counts this run's kept trees only.
fn run_family(kind: &str) -> String {
    format!("{kind}-{}-", std::process::id())
}

/// The directory a deployment fixture lives in: `/opt`, `/usr/local` or `/srv`,
/// whichever the host's own provenance probe accepts. A host with none fails the
/// leg (the root runner's host must have a directory only its owner can write).
pub fn fixture_root() -> PathBuf {
    for parent in ["/opt", "/usr/local", "/srv"] {
        let parent = Path::new(parent);
        let protected = blastit::host::facts_of(parent).is_ok_and(|facts| {
            // SAFETY: `getuid` takes no arguments and cannot fail.
            blastit::host::protected(&facts, unsafe { libc::getuid() }).is_ok()
        });
        if parent.is_dir() && protected {
            return parent.to_path_buf();
        }
    }
    panic!(
        "no directory only root can write was found in /opt, /usr/local, /srv, so a deployment \
         boot would be refused for the wrong reason: fix it with `sudo chown root:root /opt && \
         sudo chmod go-w /opt`, then rerun `{ROOT_RUNNER}`"
    );
}

/// A root-owned copy of the binary under test with the per-minor shims beside it.
///
/// A production boot finds a shim only in its own executable's directory
/// (`ProductionEnv::exe_dir`), and `cargo` builds the shims under `target/`, so
/// a deployment leg runs this copy the way an install lays it out.
pub struct StagedBinary {
    dir: PathBuf,
}

impl StagedBinary {
    /// Copies `blastit` and every `libblastit_*.so` from `target/{py,php}-sapi`.
    pub fn new(tag: &str) -> Self {
        require_root("a staged deployment binary");
        let mut dir = fixture_root();
        dir.push(format!(
            "blastit-bin-{}-{tag}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        mkdir::create_dirs(&dir).expect("create the staged binary directory");
        // Owned before anything else can panic: `Drop` releases the copy (removed on pass, kept on panic).
        let staged = Self { dir };
        fs::set_permissions(&staged.dir, fs::Permissions::from_mode(0o755))
            .expect("make the staged directory 0755");
        let binary = staged.dir.join("blastit");
        fs::copy(env!("CARGO_BIN_EXE_blastit"), &binary).expect("copy the binary under test");
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o755))
            .expect("make the staged binary 0755");
        let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
        let mut shims = 0;
        // The Node view's addon is `.node` and `make node-shim` writes it; a Node boot
        // finds it beside the executable, as the install lays it out.
        for (sapi, suffix) in [
            ("py-sapi", ".so"),
            ("php-sapi", ".so"),
            ("node-shim", ".node"),
        ] {
            let Ok(entries) = fs::read_dir(target.join(sapi)) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with("libblastit_") && name.ends_with(suffix) {
                    fs::copy(entry.path(), staged.dir.join(&name)).expect("copy a shim");
                    shims += 1;
                }
            }
        }
        assert!(
            shims > 0,
            "no libblastit_* shim under target/py-sapi, target/php-sapi or target/node-shim, so a \
             deployment boot could not load a view runtime: run `make python-runtime php-sapi \
             node-shim` (or `{ROOT_RUNNER}`, after those)"
        );
        staged
    }

    /// The staged `blastit`.
    pub fn path(&self) -> PathBuf {
        self.dir.join("blastit")
    }
}

impl Drop for StagedBinary {
    fn drop(&mut self) {
        scratch::release(&self.dir, &run_family("blastit-bin"));
    }
}

/// A root-owned copy of the test's Node 22+ and its npm, beside one boot.
///
/// A deployment refuses a `node` another uid owns (`ADR-0018` §4, `R7`), and the
/// test's Node lives under the invoking user's home, so the leg copies it as root.
/// npm is copied too: running the user's own npm as root would run code the user
/// can write. `npm ci` then runs from the copy, with an empty environment except
/// the copy's own `PATH` and a private `HOME` for npm's cache.
pub struct StagedNode {
    dir: PathBuf,
}

impl StagedNode {
    /// Copies `node` and the npm installed under the same prefix (`<prefix>/bin/node`
    /// and `<prefix>/lib/node_modules/npm`) into a fresh root-owned directory.
    pub fn new(tag: &str, node: &Path) -> Self {
        require_root("a staged Node binary");
        let npm = node
            .parent()
            .and_then(Path::parent)
            .map(|prefix| prefix.join("lib/node_modules/npm"))
            .filter(|npm| npm.join("bin/npm-cli.js").is_file())
            .unwrap_or_else(|| {
                panic!(
                    "no npm beside {}: the legs install `ws` with the npm of the Node they run",
                    node.display()
                )
            });
        let mut dir = fixture_root();
        dir.push(format!(
            "blastit-node-{}-{tag}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        mkdir::create_dirs(&dir).expect("create the staged Node directory");
        // Owned before anything else can panic: `Drop` releases the copy.
        let staged = Self { dir };
        fs::set_permissions(&staged.dir, fs::Permissions::from_mode(0o755))
            .expect("make the staged Node directory 0755");
        copy_file(node, &staged.path());
        copy_dir(&npm, &staged.dir.join("lib/node_modules/npm"));
        staged
    }

    /// The staged `node` binary: the path `BLASTIT_NODE` names.
    pub fn path(&self) -> PathBuf {
        self.dir.join("node")
    }

    /// `npm ci` in `project` (the boot's fixture), run by the staged `node` and npm.
    pub fn install(&self, project: &Path) {
        let home = self.dir.join("home");
        mkdir::create_dirs(&home).expect("npm's home directory");
        let status = Command::new(self.path())
            .arg(self.dir.join("lib/node_modules/npm/bin/npm-cli.js"))
            .args(["ci", "--ignore-scripts", "--no-audit", "--no-fund"])
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", self.dir.display()))
            .env("HOME", &home)
            .env("npm_config_cache", home.join("cache"))
            .env("npm_config_update_notifier", "false")
            .current_dir(project)
            .status()
            .expect("run npm ci with the staged Node");
        assert!(
            status.success(),
            "npm ci failed in {}: the heartbeat app installs `ws` from its lock",
            project.display()
        );
    }
}

impl Drop for StagedNode {
    fn drop(&mut self) {
        scratch::release(&self.dir, &run_family("blastit-node"));
    }
}

/// Copies one file and makes it `0755`, as an executable's copy must be.
fn copy_file(from: &Path, to: &Path) {
    fs::copy(from, to).unwrap_or_else(|err| panic!("copy {}: {err}", from.display()));
    fs::set_permissions(to, fs::Permissions::from_mode(0o755))
        .unwrap_or_else(|err| panic!("mode of {}: {err}", to.display()));
}

/// Copies a directory tree of regular files and directories. A symbolic link is left
/// out: npm's own tree does not need one, and a link is a path outside this copy.
fn copy_dir(from: &Path, to: &Path) {
    mkdir::create_dirs(to).expect("a staged directory");
    for entry in fs::read_dir(from).expect("read npm") {
        let entry = entry.expect("an npm entry");
        let file_type = entry.file_type().expect("an npm entry's type");
        let target = to.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir(&entry.path(), &target);
        } else if file_type.is_file() {
            fs::copy(entry.path(), &target).expect("copy an npm file");
        }
    }
}

/// A running deployment boot, with both streams collected as they arrive.
pub struct Deployment {
    child: Child,
    port: u16,
    stdout: Arc<Mutex<Vec<String>>>,
    stderr: Arc<Mutex<Vec<String>>>,
    /// The pipe readers, joined (bounded) before an exit is read.
    readers: Vec<JoinHandle<()>>,
    _fixture: Fixture,
    _binary: StagedBinary,
    _node: Option<StagedNode>,
}

impl Deployment {
    /// Starts the real image as root with `args`, waits for `ready`, and keeps
    /// the fixture alive for as long as the boot runs. Panics, naming
    /// [`ROOT_RUNNER`], when this process is not root or the host has no
    /// protected directory.
    pub fn start(
        tag: &str,
        uid_base: u32,
        manifest: &str,
        files: &[(&str, &str)],
        env: &[(&str, &str)],
        args: &[&str],
    ) -> Self {
        Self::boot(tag, uid_base, manifest, files, env, args, None)
    }

    /// [`Deployment::start`] for a Node entry. `files` carry the entry and the
    /// `package.json` and lock its `ws` install is made from; `npm ci` runs in the
    /// fixture as the staged `node` (see [`StagedNode`]), and the boot's `BLASTIT_NODE`
    /// is that copy.
    #[cfg(feature = "node")]
    pub fn start_node(
        tag: &str,
        uid_base: u32,
        manifest: &str,
        files: &[(&str, &str)],
        env: &[(&str, &str)],
        node: &Path,
    ) -> Self {
        Self::boot(tag, uid_base, manifest, files, env, &[], Some(node))
    }

    /// The boot both entry points share: the fixture, the staged binary, and (for a
    /// Node entry) the staged `node` that installs the fixture's dependencies.
    fn boot(
        tag: &str,
        uid_base: u32,
        manifest: &str,
        files: &[(&str, &str)],
        env: &[(&str, &str)],
        args: &[&str],
        node: Option<&Path>,
    ) -> Self {
        require_root("a deployment boot");
        boot_on_free_port(
            |port| {
                // Each attempt has its own fixture: a lost port's attempt is
                // dropped (its fixture removed) before the next one starts.
                let fixture = Fixture::new(tag);
                let staged = StagedBinary::new(tag);
                let manifest_path = fixture.write("Blastfile", manifest);
                for (name, contents) in files {
                    fixture.write(name, contents);
                }
                let node_stage = node.map(|node| StagedNode::new(tag, node));
                if let Some(stage) = &node_stage {
                    stage.install(&fixture.path);
                }
                let mut command = Command::new(staged.path());
                command
                    .args(args)
                    .env_clear()
                    .env("PORT", port.to_string())
                    .env("BLASTIT_MANIFEST", &manifest_path)
                    .env("BLASTIT_UID_BASE", uid_base.to_string())
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                match &node_stage {
                    Some(stage) => {
                        command.env("BLASTIT_NODE", stage.path());
                    }
                    None => {
                        command
                            .env("BLASTIT_APP", "app:application")
                            .env("PYTHONPATH", fixture.path.to_string_lossy().into_owned());
                    }
                }
                for (name, value) in env {
                    command.env(name, value);
                }
                if let Some(path) = library_path() {
                    command.env("LD_LIBRARY_PATH", path);
                }
                let mut child = command.spawn().expect("the blastit binary starts");
                let stdout = Arc::new(Mutex::new(Vec::new()));
                let stderr = Arc::new(Mutex::new(Vec::new()));
                let mut readers = Vec::new();
                if let Some(pipe) = child.stdout.take() {
                    readers.push(spawn_reader(pipe, Arc::clone(&stdout)));
                }
                if let Some(pipe) = child.stderr.take() {
                    readers.push(spawn_reader(pipe, Arc::clone(&stderr)));
                }
                let mut deployment = Self {
                    child,
                    port,
                    stdout,
                    stderr,
                    readers,
                    _fixture: fixture,
                    _binary: staged,
                    _node: node_stage,
                };
                match deployment.await_ready() {
                    Ok(()) => Ok(deployment),
                    // A lost port is the one failure a fresh attempt cures.
                    Err(text) if lost_the_port(&text) => Err(text),
                    // Any other failure panics here, so the fixture is kept on
                    // unwind as before.
                    Err(text) => panic!("{text}"),
                }
            },
            |booted: &Result<Self, String>| booted.as_ref().is_err_and(|text| lost_the_port(text)),
        )
        .unwrap_or_else(|text| panic!("{text}"))
    }

    /// The loopback port the boot serves on (the Node legs connect to it).
    #[cfg(feature = "node")]
    pub fn port(&self) -> u16 {
        self.port
    }

    /// The root-owned copy of the Node this boot runs, for a Node boot: the path a
    /// leg probes, since the caller's own binary never runs as root.
    #[cfg(feature = "node")]
    pub fn staged_node(&self) -> Option<PathBuf> {
        self._node.as_ref().map(StagedNode::path)
    }

    /// Waits for the `ready` event — the ordered signal, not a port probe. Both
    /// log formats are read, because a leg that is *about* the format asks for
    /// `pretty` and the two spellings share nothing. `Err` is the boot's exit
    /// (or its silence past [`READY`]), with both of its streams.
    fn await_ready(&mut self) -> Result<(), String> {
        let deadline = Instant::now() + READY;
        while Instant::now() < deadline {
            if self
                .stdout_lines()
                .iter()
                .any(|line| line.contains("\"event\":\"ready\"") || line.contains("INFO  ready"))
            {
                return Ok(());
            }
            if let Some(status) = self.child.try_wait().ok().flatten() {
                self.drain_readers();
                return Err(format!(
                    "the boot exited with {status} before `ready`\nstdout:\n{}\nstderr:\n{}",
                    self.stdout_text(),
                    self.stderr_text()
                ));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Err(format!(
            "the boot was not ready within {READY:?}\nstdout:\n{}\nstderr:\n{}",
            self.stdout_text(),
            self.stderr_text()
        ))
    }

    /// Waits, for at most a second, for the readers of an exited child to reach
    /// end of file, so its transcript is complete. Bounded, so a grandchild that
    /// still holds a pipe cannot wedge the wait.
    fn drain_readers(&self) {
        let deadline = Instant::now() + Duration::from_secs(1);
        while Instant::now() < deadline && !self.readers.iter().all(JoinHandle::is_finished) {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Every complete line stdout has produced so far.
    pub fn stdout_lines(&self) -> Vec<String> {
        self.stdout.lock().expect("the stdout buffer").clone()
    }

    pub fn stdout_text(&self) -> String {
        self.stdout_lines().join("\n")
    }

    pub fn stderr_text(&self) -> String {
        self.stderr.lock().expect("the stderr buffer").join("\n")
    }

    /// Every event of the given name that stdout has produced, parsed.
    pub fn events(&self, name: &str) -> Vec<serde_json::Value> {
        self.stdout_lines()
            .iter()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|value| value["event"].as_str() == Some(name))
            .collect()
    }

    /// Waits until stdout holds a line containing `needle`.
    pub fn wait_for_event(&self, needle: &str) -> bool {
        let deadline = Instant::now() + PATIENCE;
        while Instant::now() < deadline {
            if self.stdout_lines().iter().any(|line| line.contains(needle)) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    /// `SIGTERM` to the boot: the operator's stop. A production boot drains its open
    /// websockets (close `1001`) before it exits.
    #[cfg(feature = "node")]
    pub fn terminate(&self) {
        let pid = self.child.id();
        // SAFETY: `kill` takes a pid and a signal and touches no memory. The pid is this
        // leg's own child, which is reaped only by `await_exit` or `drop`.
        let sent = unsafe { libc::kill(pid as i32, libc::SIGTERM) };
        assert_eq!(
            sent,
            0,
            "SIGTERM to pid {pid}: {}",
            std::io::Error::last_os_error()
        );
    }

    /// Waits, bounded by `within`, for the boot to exit, and gives back its status. The
    /// boot's streams are part of a failure's message.
    #[cfg(feature = "node")]
    pub fn await_exit(&mut self, within: Duration) -> std::process::ExitStatus {
        let deadline = Instant::now() + within;
        loop {
            if let Ok(Some(status)) = self.child.try_wait() {
                self.drain_readers();
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "the boot did not exit within {within:?}\n--- stdout\n{}\n--- stderr\n{}",
                self.stdout_text(),
                self.stderr_text()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// `GET target`, answered in full.
    pub fn get(&self, target: &str) -> Response {
        self.request_with(target, &[])
    }

    /// The same, with headers of the caller's own: the trusted-client-header
    /// rules are about what a request *says*, so a leg has to be able to lie.
    pub fn request_with(&self, target: &str, extra: &[(&str, &str)]) -> Response {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap_or_else(|err| {
            panic!(
                "connecting for {target}: {err}\nstdout:\n{}",
                self.stdout_text()
            )
        });
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .expect("a read timeout");
        let mut request =
            format!("GET {target} HTTP/1.1\r\nHost: blastit.test\r\nConnection: close\r\n");
        for (name, value) in extra {
            request.push_str(&format!("{name}: {value}\r\n"));
        }
        request.push_str("\r\n");
        stream
            .write_all(request.as_bytes())
            .expect("write the request");
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).expect("the answer");
        parse_response(&raw)
    }

    /// The pids of the processes init forked, oldest first.
    pub fn children(&self) -> Vec<i32> {
        let path = format!(
            "/proc/{}/task/{}/children",
            self.child.id(),
            self.child.id()
        );
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let mut pids: Vec<i32> = text
            .split_whitespace()
            .filter_map(|pid| pid.parse().ok())
            .collect();
        pids.sort_unstable();
        pids
    }

    /// The pid of the component that runs under `uid`, if it is alive. Every
    /// process of a deployment has `gid == uid` and no groups, so the uid tells
    /// http, the scheduler, dbproxy and the views apart.
    pub fn component_uid(&self, uid: u32) -> Option<i32> {
        self.children()
            .into_iter()
            .find(|pid| process_uid(*pid) == Some(uid))
    }
}

impl Drop for Deployment {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// One parsed response: the views' own type, so both clients read a response the same way.
pub use crate::views::Response;

/// Parses one raw response with the views' parser (`views::parse`), which owns the
/// framing and the chunk decoding. A response that does not parse panics with the whole
/// raw text, so its status line stays in the failure even when the body framing is bad.
fn parse_response(raw: &[u8]) -> Response {
    let text = String::from_utf8_lossy(raw);
    crate::views::parse(&text).unwrap_or_else(|| {
        panic!(
            "a response that does not parse (no status line, or malformed chunk framing): {text:?}"
        )
    })
}

/// Reads a child's pipe into a shared list, one line at a time, on its own thread.
fn spawn_reader(pipe: impl Read + Send + 'static, sink: Arc<Mutex<Vec<String>>>) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let mut reader = std::io::BufReader::new(pipe);
        let mut line = String::new();
        loop {
            line.clear();
            match std::io::BufRead::read_line(&mut reader, &mut line) {
                Ok(0) | Err(_) => return,
                Ok(_) => sink
                    .lock()
                    .expect("the line buffer")
                    .push(line.trim_end_matches('\n').to_owned()),
            }
        }
    })
}

/// The real uid of `pid`, from `/proc/<pid>/status`; `None` when it is gone.
pub fn process_uid(pid: i32) -> Option<u32> {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    status
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))
        .and_then(|line| line.split_whitespace().next())
        .and_then(|uid| uid.parse().ok())
}

/// The interpreter's library directory, for a deployment boot started under
/// `sudo` (which drops `LD_LIBRARY_PATH`), derived from `PYO3_PYTHON`.
fn library_path() -> Option<String> {
    let python = std::env::var_os("PYO3_PYTHON")?;
    let lib = PathBuf::from(python).parent()?.parent()?.join("lib");
    lib.is_dir().then(|| lib.to_string_lossy().into_owned())
}
