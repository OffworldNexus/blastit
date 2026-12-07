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
//!
//! The boot itself is `boot.rs`'s [`Running`]: a [`Deployment`] derefs to it, so
//! its streams, requests and exit are the facade's.

use std::fs;
use std::ops::{Deref, DerefMut};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use blastit_testkit::scratch::Scratch;

use crate::ports::{boot_on_free_port, lost_the_port};
use crate::root_legs::{ROOT_RUNNER, require_root};

use crate::boot::{BootCommand, Running};

/// How long a boot may take to announce `ready`.
const READY: Duration = Duration::from_secs(30);

/// A `Blastfile` whose one view is a WSGI route, for the Python deployment and
/// release legs.
pub const WSGI_MANIFEST: &str = "\
app \"app\"
entrypoint python \"app:application\"

view app regex '.*' {}
";

/// A `0755` fixture tree in a directory other uids cannot write. The scratch ends
/// the case: removed on a pass, kept on a panic.
struct Fixture {
    path: PathBuf,
    _scratch: Scratch,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let scratch = Scratch::shared(&fixture_root(), "blastit-deploy", tag);
        let path = scratch.path().to_path_buf();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755))
            .expect("make the fixture directory 0755");
        Self {
            path,
            _scratch: scratch,
        }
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
    _scratch: Scratch,
}

impl StagedBinary {
    /// Copies `blastit` and every `libblastit_*.so` from `target/{py,php}-sapi`.
    pub fn new(tag: &str) -> Self {
        require_root("a staged deployment binary");
        let scratch = Scratch::shared(&fixture_root(), "blastit-bin", tag);
        let dir = scratch.path().to_path_buf();
        // Owned before anything else can panic: the scratch ends the copy (removed on pass, kept on panic).
        let staged = Self {
            dir,
            _scratch: scratch,
        };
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

/// A root-owned copy of the test's Node 22+ and its npm, beside one boot.
///
/// A deployment refuses a `node` another uid owns (`ADR-0018` §4, `R7`), and the
/// test's Node lives under the invoking user's home, so the leg copies it as root.
/// npm is copied too: running the user's own npm as root would run code the user
/// can write. `npm ci` then runs from the copy, with an empty environment except
/// the copy's own `PATH` and a private `HOME` for npm's cache.
pub struct StagedNode {
    dir: PathBuf,
    _scratch: Scratch,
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
        let scratch = Scratch::shared(&fixture_root(), "blastit-node", tag);
        let dir = scratch.path().to_path_buf();
        // Owned before anything else can panic: the scratch ends the copy.
        let staged = Self {
            dir,
            _scratch: scratch,
        };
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

    /// A symbolic link to the staged `node`, beside it, for a boot that names `node`
    /// through a link (`#420`). Root owns the link as it owns the copy; `owner` gives
    /// it to another uid with `chown -h`, which changes the link and not the copy.
    pub fn link(&self, owner: Option<u32>) -> PathBuf {
        let link = self.dir.join("node-link");
        std::os::unix::fs::symlink(self.path(), &link).expect("link the staged node");
        if let Some(uid) = owner {
            std::os::unix::fs::lchown(&link, Some(uid), None).expect("chown the link (-h)");
        }
        link
    }

    /// `npm ci` in `project` (the boot's fixture), run by the staged `node` and npm.
    pub fn install(&self, project: &Path) {
        let home = self.dir.join("home");
        blastit_testkit::fs::create_dirs(&home).expect("npm's home directory");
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

impl StagedNode {
    /// `npm <args>` in `project` (`run build`, for the app's own build step), run by the
    /// staged `node` and npm the way [`StagedNode::install`] runs `npm ci`.
    #[allow(dead_code)] // only the root legs of `e2e_vite_production` build an app
    pub fn run(&self, project: &Path, args: &[&str]) {
        let home = self.dir.join("home");
        blastit_testkit::fs::create_dirs(&home).expect("npm's home directory");
        let status = Command::new(self.path())
            .arg(self.dir.join("lib/node_modules/npm/bin/npm-cli.js"))
            .args(args)
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", self.dir.display()))
            .env("HOME", &home)
            .env("npm_config_cache", home.join("cache"))
            .env("npm_config_update_notifier", "false")
            .current_dir(project)
            .status()
            .expect("run npm with the staged Node");
        assert!(
            status.success(),
            "npm {args:?} failed in {}",
            project.display()
        );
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
    blastit_testkit::fs::create_dirs(to).expect("a staged directory");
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

/// What `BLASTIT_NODE` names in a Node deployment boot (`ADR-0018` §4, `#420`).
#[cfg_attr(not(feature = "node"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeNamed {
    /// The root-owned copy itself.
    Copy,
    /// A symbolic link to the copy, owned by root (`None`) or by the given uid.
    Link(Option<u32>),
}

/// A running deployment boot, with the fixtures it runs from kept alive for as long
/// as it runs. Every method of the boot ([`Running`]) is reachable through `Deref`.
pub struct Deployment {
    /// The boot. Declared first, so it is stopped before its fixtures are removed.
    running: Running,
    _fixture: Fixture,
    _binary: StagedBinary,
    _node: Option<StagedNode>,
}

impl Deref for Deployment {
    type Target = Running;

    fn deref(&self) -> &Running {
        &self.running
    }
}

impl DerefMut for Deployment {
    fn deref_mut(&mut self) -> &mut Running {
        &mut self.running
    }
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
    /// `package.json` and lock its `ws` install is made from. The copy of `node` is
    /// staged root-owned and `npm ci` runs with it (see [`StagedNode`]). `BLASTIT_NODE`
    /// names the copy or a link to it, as `named` says (see [`NodeNamed`]).
    #[cfg(feature = "node")]
    pub fn start_node_named(
        tag: &str,
        uid_base: u32,
        manifest: &str,
        files: &[(&str, &str)],
        env: &[(&str, &str)],
        node: (&Path, NodeNamed),
    ) -> Self {
        Self::boot(tag, uid_base, manifest, files, env, &[], Some(node))
    }

    /// The boot both entry points share: the fixture, the staged binary, and (for a
    /// Node entry) the staged `node` that installs the fixture's dependencies, named
    /// to the boot as `named` says.
    fn boot(
        tag: &str,
        uid_base: u32,
        manifest: &str,
        files: &[(&str, &str)],
        env: &[(&str, &str)],
        args: &[&str],
        node: Option<(&Path, NodeNamed)>,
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
                let node_stage = node.map(|(node, _)| StagedNode::new(tag, node));
                if let Some(stage) = &node_stage {
                    stage.install(&fixture.path);
                }
                // What `BLASTIT_NODE` names: the copy, or a link to it.
                let node_named =
                    node_stage
                        .as_ref()
                        .zip(node)
                        .map(|(stage, (_, named))| match named {
                            NodeNamed::Copy => stage.path(),
                            NodeNamed::Link(owner) => stage.link(owner),
                        });
                let mut command = BootCommand::new(staged.path())
                    .host("blastit.test")
                    .args(args)
                    .env("PORT", port.to_string())
                    .env("BLASTIT_MANIFEST", &manifest_path)
                    .env("BLASTIT_UID_BASE", uid_base.to_string());
                command = match &node_named {
                    Some(named) => command.env("BLASTIT_NODE", named),
                    None => command
                        .env("BLASTIT_APP", "app:application")
                        .env("PYTHONPATH", fixture.path.as_os_str()),
                };
                for (name, value) in env {
                    command = command.env(name, value);
                }
                if let Some(path) = library_path() {
                    command = command.env("LD_LIBRARY_PATH", path);
                }
                let mut deployment = Self {
                    running: command.spawn(port),
                    _fixture: fixture,
                    _binary: staged,
                    _node: node_stage,
                };
                match deployment.running.wait_event_on_stdout("ready", READY) {
                    Ok(_) => Ok(deployment),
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

    /// The root-owned copy of the Node this boot runs, for a Node boot: the path a
    /// leg probes, since the caller's own binary never runs as root.
    #[cfg(feature = "node")]
    pub fn staged_node(&self) -> Option<PathBuf> {
        self._node.as_ref().map(StagedNode::path)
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
