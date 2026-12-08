//! `TESTING_PLAN.md` §2 (applications & runtimes, static/SPA), §4 (`blastit
//! dev`: live reload, `--learn`, loopback safety, clean shutdown) and §6
//! (`body raw` fail-closed) — driven through the real binary.
//!
//! One harness for the whole file: a temporary project, a port reserved by
//! `common/ports.rs` (`28080+`), a boot whose whole stdout/stderr is collected,
//! deadline-based waits. Every leg is a real `blastit dev` on loopback; the
//! database legs dial a real PostgreSQL v3 peer (`tests/common/pg_upstream.rs`).
//! Nothing is `#[ignore]`d and nothing is skipped. A host with no NTS `libphp` +
//! shim fails its PHP legs with the command that installs it. A host whose boot
//! cannot watch every directory it needs (a container profile that denies
//! `fanotify_init`, a kernel without file handles, or a spent mark limit) fails
//! its reload legs with the errno, the filesystem and the remedy: they never pass
//! without grading a reload.

#![allow(clippy::unwrap_used, clippy::expect_used)]
// Every leg below needs at least one view runtime; a build with none has no
// test that reaches this harness, so the file is an empty suite there instead
// of a dead-code shell that `--no-default-features --all-targets` refuses.
#![cfg(any(feature = "python", feature = "php", feature = "static"))]

#[cfg(feature = "static")]
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use blastit_testkit::{child, wait};

#[cfg(any(feature = "python", feature = "php"))]
#[path = "common/pg_upstream.rs"]
mod pg_upstream;

/// The host's NTS `libphp` + shim, resolved without `blastit`.
#[cfg(feature = "php")]
#[path = "common/php_host.rs"]
mod php_host;

/// The HTTP client, request burst and calibration both concurrency legs read.
// `views.rs` is shared with the Node legs, whose chunked request framing this crate does
// not build; cfg cannot say "unused in this one test crate", so the module allow stays.
#[path = "common/views.rs"]
#[allow(dead_code)]
mod views;

#[cfg(any(feature = "python", feature = "php"))]
use views::Client;
use views::Response;

/// The static/SPA fixture and the two-backend seam the §2 static legs share.
#[cfg(feature = "static")]
#[path = "common/static_assets.rs"]
mod static_assets;

/// The loopback ports every fixture boots on.
#[path = "common/ports.rs"]
mod ports;

#[cfg(feature = "python")]
#[path = "common/dev_roots.rs"]
mod dev_roots;

/// The temporary project root every fixture lives in.
#[path = "common/project.rs"]
mod project;

/// The `/proc` probes the shutdown leg reads.
#[path = "common/proc.rs"]
mod proc;

/// The banner row a no-method view prints, asserted by the Python and PHP legs.
#[cfg(any(feature = "python", feature = "php"))]
#[path = "common/banner.rs"]
mod banner;

/// Writing the fixture interpreters this suite's refusals read.
#[path = "common/exec.rs"]
#[allow(dead_code)]
mod exec;

/// The boot facade every `blastit dev` launch goes through (`common/boot.rs`).
#[path = "common/boot.rs"]
#[expect(dead_code, reason = "this suite uses a subset of the boot facade")]
mod boot;
use boot::{BootCommand, Running};

/// The two-view live-reload project and its app.
#[cfg(feature = "python")]
#[path = "common/reload.rs"]
mod reload;

/// Only the two tests that hold a port themselves take it (`static`'s port race,
/// the seccomp one under `python`).
#[cfg(any(
    feature = "static",
    all(
        feature = "python",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
use ports::hold_free_port;

/// The view that burns CPU with no request open, shared with `e2e_prod_refusals.rs`.
#[cfg(feature = "python")]
#[path = "common/burn.rs"]
#[allow(dead_code)]
mod burn;

use ports::{PORT_ATTEMPTS, boot_on_free_port, boot_on_ports, free_port, lost_the_port};
use project::Project;
#[cfg(feature = "python")]
use reload::{RELOAD_APP, RELOAD_MANIFEST};

#[cfg(feature = "static")]
use static_assets::{MOUNTS_MANIFEST, SPA_INDEX, SPA_MANIFEST, write_mounts, write_spa};

#[cfg(any(feature = "python", feature = "php", feature = "static"))]
use views::assert_200;
#[cfg(any(feature = "python", feature = "php"))]
use views::burst;

/// The binary cargo built for this suite.
const BINARY: &str = env!("CARGO_BIN_EXE_blastit");

/// How long a boot may take to answer, or to be refused.
const BOOT_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a boot may take to leave after `SIGTERM`/`SIGINT`. A promptness assertion,
/// so it is not the busy-host bound: a drained boot still up after this has hung.
const STOP_TIMEOUT: Duration = Duration::from_secs(10);

/// What the port and the exit may take past [`STOP_TIMEOUT`].
#[cfg(feature = "static")]
const STOP_SLACK: Duration = Duration::from_secs(10);

/// The default command line: no live reload, so a case that is not about the
/// watcher reads the configuration it booted with.
const NO_RELOAD: &[&str] = &["--no-reload"];

/// `target/py-sapi`, where `make py-sapi` writes the per-minor CPython shims.
fn python_shim_dir() -> Option<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/py-sapi");
    dir.is_dir().then_some(dir)
}

/// The documented `sql.denied` line for `route`, in either log format.
#[cfg(any(feature = "python", feature = "php"))]
fn denial_line<'a>(log: &'a str, needle: &str, route: &str) -> Option<&'a str> {
    let aligned = format!("  {route}  ");
    let json = format!("\"route\":\"{route}\"");
    log.lines().find(|line| {
        line.contains("sql.denied")
            && line.contains(needle)
            && (line.contains(&aligned) || line.contains(&json))
    })
}

/// Waits until the denial for `needle` on `route` is on stdout.
#[cfg(any(feature = "python", feature = "php"))]
fn wait_for_denial(dev: &Dev, needle: &str, route: &str) -> String {
    let deadline = Instant::now() + BOOT_TIMEOUT;
    loop {
        if let Some(line) = denial_line(&dev.text(), needle, route) {
            return line.to_owned();
        }
        assert!(
            Instant::now() < deadline,
            "no `sql.denied` line for {route} naming {needle:?}:\n{}",
            dev.text()
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// The dev command line every case runs: an empty environment plus the loader
/// variables the embedded CPython needs, exactly as `make check` sets them.
///
/// `env_clear` is what a developer's shell is not, so nothing ambient can make a
/// probe and the boot disagree; the two values a dev boot does take from outside are
/// the lab budgets (`common/lab.rs`): a shell's exported `BLASTIT_PROBE_TIMEOUT_MS`
/// wins over the lab default, and `extra` wins over both.
/// `BLASTIT_MEM_HIGH_WATERMARK=100` keeps a loaded host from turning a story about
/// WSGI into the documented memory refusal.
fn dev_boot(dir: &Path, port: u16, extra: &[(&str, &str)], flags: &[&str]) -> BootCommand {
    let mut boot = BootCommand::new(BINARY)
        .dir(dir)
        .args(&["dev"])
        .args(flags)
        .args(&["--port", &port.to_string()])
        .inherit(&["LD_LIBRARY_PATH", "HOME", "TMPDIR", "PATH"])
        .budgets(boot::lab::Forwarded::from_process_or_lab_default())
        .env("BLASTIT_MEM_HIGH_WATERMARK", "100");
    if let Some(shim) = python_shim_dir() {
        boot = boot.env("BLASTIT_PY_SHIM_DIR", shim);
    }
    for (name, value) in extra {
        boot = boot.env(name, value);
    }
    boot
}

/// What a finished run wrote, as the cases read it.
fn outcome_of(collected: child::Collected) -> Outcome {
    Outcome {
        status: collected.status,
        stdout: String::from_utf8_lossy(&collected.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&collected.stderr).into_owned(),
    }
}

/// A boot that ran to an end — a refusal, or a serving boot the deadline killed.
struct Outcome {
    /// The exit status, or `None` when [`BOOT_TIMEOUT`] ended the run.
    status: Option<ExitStatus>,
    /// Everything the boot wrote on fd 1.
    stdout: String,
    /// Everything the boot wrote on fd 2.
    stderr: String,
}

impl Outcome {
    /// Asserts the boot refused: a non-zero exit, and nothing on stdout — a
    /// startup error is prose on descriptor 2 (§1.1).
    fn refused_with(&self, what: &str) {
        assert!(
            self.status.is_some_and(|status| !status.success()),
            "{what}:\n{}",
            self.stderr
        );
        assert!(
            self.stdout.is_empty(),
            "{what}: a startup refusal writes nothing on stdout: {:?}",
            self.stdout
        );
    }
}

/// One boot at a time across this file: a wall-clock leg is only honest when
/// nothing else of this binary is forking.
fn boot_lock() -> std::sync::MutexGuard<'static, ()> {
    static SERIAL: Mutex<()> = Mutex::new(());
    SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Runs `blastit dev` to an end and returns what it said.
fn run_dev(project: &Project, extra: &[(&str, &str)]) -> Outcome {
    run_dev_with(project, extra, NO_RELOAD)
}

/// [`run_dev`] with `flags` on the command line.
fn run_dev_with(project: &Project, extra: &[(&str, &str)], flags: &[&str]) -> Outcome {
    run_dev_at(&project.dir, extra, flags)
}

/// [`run_dev_with`] started in `dir`, a directory of the project: a leg whose
/// Blastfile sits below a parent pin boots from there.
fn run_dev_at(dir: &Path, extra: &[(&str, &str)], flags: &[&str]) -> Outcome {
    let _serial = boot_lock();
    // A refusal never binds, so `EADDRINUSE` in its output means the boot *tried*
    // to serve and another process held the port: a fresh port is taken.
    // Killed and reaped at the bound, with both pipes read to their end.
    boot_on_free_port(
        |port| outcome_of(dev_boot(dir, port, extra, flags).run(wait::PATIENCE)),
        lost_port,
    )
}

/// Whether a boot's transcript says it lost its port to another process.
fn lost_port(outcome: &Outcome) -> bool {
    lost_the_port(&outcome.stdout) || lost_the_port(&outcome.stderr)
}

// ---------------------------------------------------------------------------
// §4: the runtime root's name needs a random source (`R20`). Production reads
// `/dev/urandom`; the refusal legs hand `blastit dev` a real empty file or a
// real unopenable node through the hidden `--random-source` flag, so they need
// no namespace and no mount.
// ---------------------------------------------------------------------------

/// The fixtures are a static SPA, so the boots need no interpreter.
#[cfg(feature = "static")]
mod runtime_root {
    use super::*;

    /// A `0700` directory at `path`, created if it is missing.
    fn private_dir(path: &Path) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        blastit_testkit::fs::create_private_dirs(path).expect("a runtime base directory");
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
            .expect("a 0700 runtime base directory");
        path.to_path_buf()
    }

    /// The `blastit-dev-*` roots directly inside `base`.
    fn runtime_roots(base: &Path) -> Vec<PathBuf> {
        let entries = std::fs::read_dir(base).expect("the runtime base");
        entries
            .map(|entry| entry.expect("a runtime base entry").path())
            .filter(|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with("blastit-dev-"))
            })
            .collect()
    }

    /// `blastit dev` reading its root's nonce from `source` (`--random-source`),
    /// with `$XDG_RUNTIME_DIR` / `$TMPDIR` pointed at `runtime` and `tmp`.
    fn dev_with_random_source(
        project: &Project,
        source: &Path,
        runtime: &Path,
        tmp: &Path,
    ) -> Outcome {
        let _serial = boot_lock();
        // Killed and reaped at the bound, with both pipes read to their end.
        boot_on_free_port(
            |port| {
                let extra = [
                    (
                        "XDG_RUNTIME_DIR",
                        runtime.to_str().expect("a UTF-8 runtime path"),
                    ),
                    ("TMPDIR", tmp.to_str().expect("a UTF-8 temporary path")),
                ];
                let source = source.to_str().expect("a UTF-8 random source path");
                let boot = dev_boot(&project.dir, port, &extra, NO_RELOAD)
                    .args(&["--random-source", source]);
                outcome_of(boot.run(wait::PATIENCE))
            },
            lost_port,
        )
    }

    /// The refusal leg for one unreadable random source. `make_source` builds the
    /// real node the boot is pointed at. The boot must exit `1` and print one
    /// refusal line naming that source, which must contain every `must_contain`
    /// fragment and none of the `must_not_contain` ones. It must also have created
    /// no root in either base, because the nonce is read before anything is made.
    fn dev_refuses_when_the_random_source_is_unreadable(
        tag: &str,
        make_source: fn(&Path),
        must_contain: &[&str],
        must_not_contain: &[&str],
    ) {
        let project = Project::new(tag);
        project.write("Blastfile", SPA_MANIFEST);
        write_spa(&project.dir);
        let source = project.path("urandom");
        make_source(&source);
        let runtime = private_dir(&project.path("runtime"));
        let tmp = private_dir(&project.path("tmp"));

        let outcome = dev_with_random_source(&project, &source, &runtime, &tmp);
        let code = outcome.status.and_then(|status| status.code());
        outcome.refused_with("a boot with an unreadable random source did not refuse");
        assert_eq!(code, Some(1), "`dev_fail` exits 1:\n{}", outcome.stderr);

        let named = source.display().to_string();
        let prefix = format!("blastit dev: runtime root: cannot read the random source {named}: ");
        let refusal = outcome
            .stderr
            .lines()
            .find(|line| line.starts_with(&prefix))
            .unwrap_or_else(|| panic!("the refusal does not name {named}:\n{}", outcome.stderr));
        for fragment in must_contain {
            assert!(
                refusal.contains(fragment),
                "the refusal lacks {fragment:?}: {refusal}"
            );
        }
        for fragment in must_not_contain {
            assert!(
                !refusal.contains(fragment),
                "the refusal leaks {fragment:?}: {refusal}"
            );
        }
        for base in [&runtime, &tmp] {
            let roots = runtime_roots(base);
            assert!(
                roots.is_empty(),
                "a runtime root exists after the refusal: {roots:?}"
            );
        }
    }

    /// A random source that cannot be opened (a socket node answers `ENXIO`)
    /// refuses the boot, and no runtime root exists.
    #[test]
    fn dev_refuses_when_urandom_cannot_be_opened() {
        dev_refuses_when_the_random_source_is_unreadable(
            "urandom-open",
            |path| {
                drop(std::os::unix::net::UnixListener::bind(path).expect("a socket node"));
            },
            &[],
            &["failed to fill"],
        );
    }

    /// A random source that yields no bytes (a short read) refuses the boot with
    /// the entropy-source reason, and no std internals leak into the sentence.
    #[test]
    fn dev_refuses_when_urandom_yields_no_bytes() {
        dev_refuses_when_the_random_source_is_unreadable(
            "urandom-eof",
            |path| {
                std::fs::write(path, b"").expect("an empty random source");
            },
            &["too few bytes"],
            &["failed to fill", "os error"],
        );
    }

    /// A normal boot creates its `0700` runtime root under `$XDG_RUNTIME_DIR` and
    /// nowhere else (`R20`).
    #[test]
    fn dev_creates_a_0700_runtime_root_under_xdg_runtime_dir() {
        use std::os::unix::fs::PermissionsExt;
        let project = Project::new("runtime-root");
        project.write("Blastfile", SPA_MANIFEST);
        write_spa(&project.dir);
        let runtime = private_dir(&project.path("runtime"));
        let tmp = private_dir(&project.path("tmp"));
        let runtime_env = runtime.to_str().expect("a UTF-8 runtime path");
        let tmp_env = tmp.to_str().expect("a UTF-8 temporary path");

        let mut dev = Dev::start(
            &project,
            &[("XDG_RUNTIME_DIR", runtime_env), ("TMPDIR", tmp_env)],
        );
        let dev = StopOnDrop(&mut dev);
        dev.0.wait_ready("/");

        let roots = runtime_roots(&runtime);
        assert_eq!(
            roots.len(),
            1,
            "one runtime root under XDG_RUNTIME_DIR while serving: {roots:?}\n{}",
            dev.0.text()
        );
        let mode = std::fs::metadata(&roots[0])
            .expect("the runtime root")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o700, "the runtime root is not private");
        assert!(
            runtime_roots(&tmp).is_empty(),
            "the root also landed under TMPDIR"
        );
    }
}

/// Whether `GET /` on `port` gets an HTTP status line back. A connection that is
/// accepted but never answered (the race test's own held listener) fails after
/// 250 ms rather than [`views::REQUEST_TIMEOUT`].
#[cfg(feature = "static")]
fn probe_root(port: u16) -> bool {
    let wire = views::frame("127.0.0.1", "GET", "/", &[], views::Body::Empty);
    views::round_trip(port, &wire, Duration::from_millis(250)).is_some()
}

/// One `blastit dev` on `port` against `project`: `Ok` with the port once `GET /`
/// is answered, or the boot's transcript when it exits (or the deadline ends it)
/// first.
#[cfg(feature = "static")]
fn serve_once(project: &Project, port: u16) -> Result<u16, String> {
    let mut running = dev_boot(&project.dir, port, &[], NO_RELOAD).spawn(port);
    let deadline = Instant::now() + BOOT_TIMEOUT;
    let answered = loop {
        if running
            .child
            .try_wait()
            .expect("the boot's state")
            .is_some()
            || Instant::now() >= deadline
        {
            break false;
        }
        if probe_root(port) {
            break true;
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    running.kill();
    if answered {
        return Ok(port);
    }
    Err(running.transcript())
}

/// A boot whose first port another process holds, before the boot binds it,
/// does not fail: the helper takes the next port, and `blastit dev` serves there.
/// The first port is a real loopback listener this test owns, so `EADDRINUSE`
/// is the child's own bind failing against it.
#[cfg(feature = "static")]
#[test]
fn a_boot_that_loses_its_port_answers_on_a_fresh_one() {
    let _serial = boot_lock();
    let project = Project::new("port-race");
    project.write("Blastfile", SPA_MANIFEST);
    write_spa(&project.dir);

    let mut chosen = 0;
    let mut held: Option<(u16, TcpListener)> = None;
    let mut attempts = 0;
    let served = boot_on_ports(
        || {
            chosen += 1;
            if chosen == 1 {
                let (port, listener) = hold_free_port();
                held = Some((port, listener));
                return port;
            }
            free_port()
        },
        |port| {
            attempts += 1;
            serve_once(&project, port)
        },
        |attempt: &Result<u16, String>| attempt.as_ref().is_err_and(|text| lost_the_port(text)),
    );
    let port = served.unwrap_or_else(|text| panic!("the boot never answered:\n{text}"));
    let (held_port, _listener) = held.expect("the first port was chosen");
    assert_ne!(
        port, held_port,
        "the boot answered on the port the test held"
    );
    assert_eq!(
        attempts, 2,
        "the first boot lost its port, the second served"
    );
}

/// What a wait saw on one turn.
enum Poll {
    Ready,
    Waiting,
    LostThePort,
    Exited(ExitStatus),
}

/// How every launch of one boot is confined, relaunches included: the `errno` a
/// seccomp filter answers `fanotify_init` with, and the umask the boot runs under
/// (an `execve` keeps it, so every image the boot execs inherits it).
#[derive(Clone, Copy, Default)]
struct Launch {
    deny: Option<i32>,
    umask: Option<libc::mode_t>,
}

/// Sets `umask` in the child between `fork` and `exec`, so the test process keeps
/// its own mask and no parallel test sees this one.
fn set_umask(command: &mut Command, umask: Option<libc::mode_t>) {
    use std::os::unix::process::CommandExt;

    let Some(mask) = umask else { return };
    // SAFETY: `umask(2)` takes an integer, touches no memory and is
    // async-signal-safe, which the `pre_exec` hook must be.
    unsafe {
        command.pre_exec(move || {
            libc::umask(mask);
            Ok(())
        })
    };
}

/// What every launch of one boot shares: the project, the environment and flags, and
/// how the process is confined. A relaunch on another port is the same spec.
struct Spec {
    dir: PathBuf,
    extra: Vec<(String, String)>,
    flags: Vec<String>,
    /// How every launch of this boot is confined, relaunches included.
    launch: Launch,
}

impl Spec {
    fn new(project: &Project, extra: &[(&str, &str)], flags: &[&str], launch: Launch) -> Self {
        Self {
            dir: project.dir.clone(),
            extra: extra
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect(),
            flags: flags.iter().map(|flag| (*flag).to_owned()).collect(),
            launch,
        }
    }

    /// The command for one launch on `port`, confined as the spec says.
    fn boot(&self, port: u16) -> BootCommand {
        let pairs: Vec<(&str, &str)> = self
            .extra
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        let flags: Vec<&str> = self.flags.iter().map(String::as_str).collect();
        let launch = self.launch;
        dev_boot(&self.dir, port, &pairs, &flags).configure(move |command| {
            confine(command, launch.deny);
            set_umask(command, launch.umask);
        })
    }
}

/// A running `blastit dev`: the facade's [`Running`] (every method and field of it is
/// reachable through `Deref`), the spec its relaunches use, and the one-boot lock.
struct Dev {
    spec: Spec,
    running: Running,
    /// Released by [`Dev::stop`], so the next boot in this file may start.
    serial: Option<MutexGuard<'static, ()>>,
}

impl Deref for Dev {
    type Target = Running;

    fn deref(&self) -> &Running {
        &self.running
    }
}

impl DerefMut for Dev {
    fn deref_mut(&mut self) -> &mut Running {
        &mut self.running
    }
}

impl Dev {
    /// Starts a boot in `project` with `extra` on top of an empty environment.
    #[cfg(any(feature = "python", feature = "static"))]
    fn start(project: &Project, extra: &[(&str, &str)]) -> Self {
        Self::start_with(project, extra, NO_RELOAD)
    }

    /// [`Dev::start`] with `flags` on the command line (live reload, `--learn`).
    fn start_with(project: &Project, extra: &[(&str, &str)], flags: &[&str]) -> Self {
        let spec = Spec::new(project, extra, flags, Launch::default());
        Self::launch(spec, free_port(), boot_lock())
    }

    /// [`Dev::start`] with live reload on, under a seccomp filter that answers
    /// `fanotify_init` with `errno` inside the boot process itself (`EPERM` is a
    /// container profile's refusal, `ENOSYS` a kernel without fanotify). No
    /// environment seam: the refusal is the kernel's.
    #[cfg(all(
        feature = "python",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    fn start_denying_fanotify_init(project: &Project, extra: &[(&str, &str)], errno: i32) -> Self {
        Self::start_denying_fanotify_init_on(project, extra, errno, free_port())
    }

    /// [`Dev::start_denying_fanotify_init`] on `port`.
    #[cfg(all(
        feature = "python",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    fn start_denying_fanotify_init_on(
        project: &Project,
        extra: &[(&str, &str)],
        errno: i32,
        port: u16,
    ) -> Self {
        let launch = Launch {
            deny: Some(errno),
            ..Launch::default()
        };
        Self::launch(Spec::new(project, extra, &[], launch), port, boot_lock())
    }

    /// [`Dev::start_with`] under `umask`, with live reload on: the boot and every
    /// image it execs run with that mask, as a shell's `umask` would leave them.
    #[cfg(feature = "python")]
    fn start_under_umask(project: &Project, extra: &[(&str, &str)], umask: libc::mode_t) -> Self {
        let launch = Launch {
            umask: Some(umask),
            ..Launch::default()
        };
        Self::launch(
            Spec::new(project, extra, &[], launch),
            free_port(),
            boot_lock(),
        )
    }

    /// One launch of `spec` on `port`, under the one-boot lock. The one place a
    /// boot's process comes into being, so a relaunch is the same launch as the first.
    fn launch(spec: Spec, port: u16, serial: MutexGuard<'static, ()>) -> Self {
        let running = spec.boot(port).spawn(port);
        Self {
            spec,
            running,
            serial: Some(serial),
        }
    }

    /// Waits until the boot answers `path`, or panics naming what it said.
    fn wait_ready(&mut self, path: &str) {
        self.wait(&format!("answer {path}"), |dev| {
            if dev.try_request("GET", path).is_some() {
                Poll::Ready
            } else {
                dev.poll()
            }
        });
    }

    /// Waits until init announces `name`, failing with the boot's transcript.
    #[cfg(any(feature = "python", feature = "php"))]
    fn wait_event(&mut self, name: &str) {
        self.wait(&format!("announce {name}"), |dev| {
            if dev.events().iter().any(|event| event["event"] == name) {
                Poll::Ready
            } else {
                dev.poll()
            }
        });
    }

    /// Runs `poll` to [`Poll::Ready`]. The first attempt is the launch already
    /// running; a launch that lost its port is relaunched on the next port
    /// [`boot_on_ports`] takes, so the retry is the shared helper's.
    fn wait(&mut self, what: &str, mut poll: impl FnMut(&mut Self) -> Poll) {
        let mut running = Some(self.port);
        let last = boot_on_ports(
            || running.take().unwrap_or_else(free_port),
            |port| {
                if port != self.port {
                    self.relaunch(port);
                }
                self.await_poll(&mut poll)
            },
            |settled| matches!(settled, Poll::LostThePort),
        );
        match last {
            Poll::Ready => {}
            Poll::LostThePort => panic!(
                "`blastit dev` could not bind port {} in {PORT_ATTEMPTS} attempts \
                 (EADDRINUSE): a harness isolation failure, not a `{what}` failure:\n{}",
                self.port,
                self.text()
            ),
            Poll::Exited(status) => panic!(
                "`blastit dev` exited before it could {what} ({status}):\n{}",
                self.text()
            ),
            Poll::Waiting => panic!(
                "`blastit dev` did not {what} on 127.0.0.1:{} within {BOOT_TIMEOUT:?}:\n{}",
                self.port,
                self.text()
            ),
        }
    }

    /// Polls `poll` until it leaves [`Poll::Waiting`], or [`BOOT_TIMEOUT`] passes
    /// (which reads as `Waiting`).
    fn await_poll(&mut self, poll: &mut impl FnMut(&mut Self) -> Poll) -> Poll {
        let deadline = Instant::now() + BOOT_TIMEOUT;
        loop {
            match poll(self) {
                Poll::Waiting => {}
                settled => return settled,
            }
            if Instant::now() >= deadline {
                return Poll::Waiting;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    /// Whether the child exited, and if it lost the port.
    fn poll(&mut self) -> Poll {
        match self.child.try_wait() {
            Ok(Some(status)) => {
                // Reaping the child does not drain its pipes: the transcript is
                // only complete once the readers reach end of file.
                self.drain_readers();
                if lost_the_port(&self.text()) {
                    Poll::LostThePort
                } else {
                    Poll::Exited(status)
                }
            }
            _ => Poll::Waiting,
        }
    }

    /// Stops a dead or wedged launch and starts a fresh one on `port`.
    fn relaunch(&mut self, port: u16) {
        self.running.kill();
        self.running = self.spec.boot(port).spawn(port);
    }

    /// One request, or `None` while the boot does not answer.
    fn try_request(&self, method: &str, path: &str) -> Option<Response> {
        views::request(self.port, method, path)
    }

    /// One request that must be answered, with the boot's transcript on failure.
    fn request(&self, method: &str, path: &str) -> Response {
        self.try_request(method, path).unwrap_or_else(|| {
            panic!(
                "no answer to {method} {path} on 127.0.0.1:{}:\n{}",
                self.port,
                self.text()
            )
        })
    }

    /// One `GET` that must be answered.
    fn get(&self, path: &str) -> Response {
        self.request("GET", path)
    }
    /// One request with its own headers, whose head must be read (`ETag`, `304`, `HEAD`).
    #[cfg(feature = "static")]
    fn raw(&self, method: &str, target: &str, headers: &[(&str, &str)]) -> Response {
        views::request_with(self.port, method, target, headers, None).unwrap_or_else(|| {
            panic!(
                "no answer to {method} {target} on 127.0.0.1:{}:\n{}",
                self.port,
                self.text()
            )
        })
    }

    #[cfg(feature = "python")]
    fn json_request(&self, method: &str, path: &str) -> serde_json::Value {
        let response = self.request(method, path);
        serde_json::from_str(&response.body).unwrap_or_else(|err| {
            panic!(
                "{path} did not answer JSON ({err}): {:?}\n{}",
                response.body,
                self.text()
            )
        })
    }

    /// The client half, for a request thread that cannot borrow the process.
    #[cfg(any(feature = "python", feature = "php"))]
    fn client(&self) -> Client {
        Client { port: self.port }
    }

    /// Every stdout line parsed as an event.
    #[cfg(any(feature = "python", feature = "php"))]
    fn events(&self) -> Vec<serde_json::Value> {
        self.stdout_lines()
            .iter()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .collect()
    }

    /// Every `name` event, in order.
    #[cfg(any(feature = "python", feature = "php"))]
    fn events_named(&self, name: &str) -> Vec<serde_json::Value> {
        self.events()
            .into_iter()
            .filter(|event| event["event"] == name)
            .collect()
    }

    /// Waits bounded for the first `name` event naming `needle` in its `files`,
    /// `path` or `message` field.
    #[cfg(any(feature = "python", feature = "php"))]
    fn wait_event_mentioning(&self, name: &str, needle: &str) -> serde_json::Value {
        let deadline = Instant::now() + BOOT_TIMEOUT;
        loop {
            if let Some(event) = self.events_named(name).into_iter().find(|event| {
                event["files"].as_array().is_some_and(|files| {
                    files
                        .iter()
                        .any(|file| file.as_str().is_some_and(|file| file.contains(needle)))
                }) || event["path"].as_str() == Some(needle)
                    || event["message"]
                        .as_str()
                        .is_some_and(|message| message.contains(needle))
            }) {
                return event;
            }
            assert!(
                Instant::now() < deadline,
                "no `{name}` event naming {needle}:\n{}",
                self.text()
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    /// The pids init has announced for `route`, sorted and de-duplicated.
    #[cfg(any(feature = "python", feature = "php"))]
    fn spawned_pids(&self, route: &str) -> Vec<u32> {
        let mut pids: Vec<u32> = self
            .events()
            .iter()
            .filter(|event| event["event"] == "process.spawned" && event["route"] == route)
            .filter_map(|event| event["pid"].as_u64())
            .filter_map(|pid| u32::try_from(pid).ok())
            .collect();
        pids.sort_unstable();
        pids.dedup();
        pids
    }

    /// The spawned pid set once init's event stream has stopped growing.
    #[cfg(any(feature = "python", feature = "php"))]
    fn settled_spawned(&self, route: &str) -> Vec<u32> {
        let deadline = Instant::now() + Duration::from_secs(5);
        let quiet = Duration::from_millis(300);
        let mut last = self.spawned_pids(route);
        let mut since = Instant::now();
        loop {
            if Instant::now() > deadline {
                return last;
            }
            std::thread::sleep(Duration::from_millis(20));
            let now = self.spawned_pids(route);
            if now == last {
                if since.elapsed() >= quiet {
                    return now;
                }
            } else {
                last = now;
                since = Instant::now();
            }
        }
    }

    /// The pids of the views this boot considers live, from its own events.
    #[cfg(feature = "php")]
    fn live_view_pids(&self) -> Vec<u32> {
        let mut live: Vec<u32> = Vec::new();
        for event in self.events() {
            let pid = event["pid"].as_u64().unwrap_or(0) as u32;
            match event["event"].as_str().unwrap_or_default() {
                "process.spawned" => live.push(pid),
                "process.exited" | "process.retired" => live.retain(|live| *live != pid),
                _ => {}
            }
        }
        live.sort_unstable();
        live.dedup();
        live
    }

    /// The boot's whole transcript: stdout events then stderr, one per line.
    fn text(&self) -> String {
        format!("{}\n{}", self.stdout_text(), self.stderr_text())
    }

    /// The child's command line, from `/proc` (stage 1's, after the `execve`).
    #[cfg(feature = "static")]
    fn cmdline(&self) -> String {
        proc::cmdline(self.child.id())
    }

    /// The `--dev-root` stage 1 was given.
    #[cfg(feature = "static")]
    fn dev_root(&self) -> PathBuf {
        proc::dev_root(self.child.id())
    }

    /// Every process init forked, recursively, with its `starttime`.
    #[cfg(feature = "static")]
    fn descendants(&self) -> Vec<(i32, u64)> {
        proc::descendants(self.child.id())
    }

    /// `SIGTERM`, a bounded wait for exit `0`, then `SIGKILL`; returns the status.
    fn terminate(&mut self) -> Option<ExitStatus> {
        let status = self.running.terminate_within(STOP_TIMEOUT);
        self.serial = None;
        status
    }

    /// Stops the boot, leaving a fresh one possible in this file.
    fn stop(&mut self) {
        let _ = self.terminate();
    }
}

/// A boot stopped by a panicking assertion still removes its process.
struct StopOnDrop<'a>(&'a mut Dev);

impl Drop for StopOnDrop<'_> {
    fn drop(&mut self) {
        self.0.stop();
    }
}

// ---------------------------------------------------------------------------
// §2/§4: a multi-view WSGI project on both supported minors.
// ---------------------------------------------------------------------------

/// A two-view WSGI project whose only grants come from one shared trait.
#[cfg(feature = "python")]
const GRANT_MANIFEST: &str = "\
app \"shop\"
entrypoint python \"app:application\"

postgres $DATABASE_URL

trait shop {
    postgres {
        select products(id, name)
        insert products(id, name)
    }
}

view read GET \"/a/*\" {
    use shop
}

view write POST \"/b/*\" {
    use shop
}
";

/// The app: a minimal PostgreSQL v3 client over the route's own dbproxy socket.
/// Every statement is a **prepared** statement with `$1` binds and never an
/// inlined literal, so the suite proves the parameterized form the story names.
#[cfg(feature = "python")]
const GRANT_APP: &str = r#"
import json
import os
import socket
import struct


def _read_exact(sock, count):
    body = b""
    while len(body) < count:
        chunk = sock.recv(count - len(body))
        if not chunk:
            raise OSError(0, "the server closed the session")
        body += chunk
    return body


def _until_ready(sock):
    while True:
        tag = _read_exact(sock, 1)
        length = struct.unpack("!I", _read_exact(sock, 4))[0]
        body = _read_exact(sock, length - 4)
        if tag == b"E":
            raise RuntimeError("pg: " + body.decode("utf-8", "replace"))
        if tag == b"Z":
            return


def _session():
    url = os.environ["DATABASE_URL"]
    query = url.split("?", 1)[1] if "?" in url else ""
    params = dict(part.split("=", 1) for part in query.split("&") if "=" in part)
    path = os.path.join(params.get("host", "/proc/self/cwd"),
                        ".s.PGSQL." + params.get("port", "5432"))
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    sock.settimeout(10)
    sock.connect(path)
    startup = struct.pack("!I", 196608)
    for name, value in (("user", "blastit"), ("database", "app")):
        startup += name.encode() + b"\0" + value.encode() + b"\0"
    startup += b"\0"
    sock.sendall(struct.pack("!I", len(startup) + 4) + startup)
    _until_ready(sock)
    return sock


def pg(sql, *values):
    sock = _session()
    try:
        body = b"\0" + sql.encode() + b"\0" + struct.pack("!H", 0)
        sock.sendall(b"P" + struct.pack("!I", len(body) + 4) + body)
        body = b"\0\0" + struct.pack("!HH", 0, len(values))
        for value in values:
            raw = value.encode()
            body += struct.pack("!I", len(raw)) + raw
        body += struct.pack("!H", 0)
        sock.sendall(b"B" + struct.pack("!I", len(body) + 4) + body)
        sock.sendall(b"D" + struct.pack("!I", 6) + b"P\0")
        body = b"\0" + struct.pack("!I", 0)
        sock.sendall(b"E" + struct.pack("!I", len(body) + 4) + body)
        sock.sendall(b"S" + struct.pack("!I", 4))
        _until_ready(sock)
    finally:
        sock.close()


READ = "SELECT id, name FROM products WHERE id = $1"
WRITE = "INSERT INTO products (id, name) VALUES ($1, $2)"
DENIED_STATEMENT = "SELECT id, name FROM orders WHERE id = $1"
DENIED_COLUMN = "SELECT id, name, cost FROM products WHERE id = $1"


def application(environ, start_response):
    path = environ.get("PATH_INFO", "/")
    status = "200 OK"
    try:
        if path.endswith("/env"):
            payload = {"pid": os.getpid(), "env": dict(os.environ)}
        elif path.endswith("/read"):
            pg(READ, "7")
            payload = {"ok": True}
        elif path.endswith("/write"):
            pg(WRITE, "7", "widget")
            payload = {"ok": True}
        elif path.endswith("/deny_statement"):
            pg(DENIED_STATEMENT, "7")
            payload = {"ok": True}
        elif path.endswith("/deny_column"):
            pg(DENIED_COLUMN, "7")
            payload = {"ok": True}
        elif path.endswith("/literal"):
            pg("SELECT 'alice' FROM products")
            payload = {"ok": True}
        else:
            pg(READ, "7")
            payload = {"ok": True}
    except Exception as err:  # noqa: BLE001 - the body is the diagnosis
        payload = {"error": str(err)}
        status = "500 Internal Server Error"
    body = json.dumps(payload).encode()
    start_response(status, [("Content-Type", "application/json"),
                            ("Content-Length", str(len(body)))])
    return [body]
"#;

/// §2: on CPython 3.13 **and** 3.14, each view runs only the statements the
/// shared trait grants, and no database credential reaches a worker.
#[cfg(feature = "python")]
#[test]
fn a_multi_view_wsgi_project_runs_only_its_trait_grants_on_both_minors() {
    for minor in ["3.13", "3.14"] {
        grant_leg(minor);
    }
}

/// One minor's leg of the multi-view grant story.
#[cfg(feature = "python")]
fn grant_leg(minor: &str) {
    use pg_upstream::PgUpstream;

    let server = PgUpstream::start();
    let secret = format!("real-secret-{}", std::process::id());
    let url = format!(
        "postgresql://real-user:{secret}@127.0.0.1:{}/shop?sslmode=disable",
        server.port()
    );
    let project = Project::new(&format!("grants-{}", minor.replace('.', "")));
    project.write("Blastfile", GRANT_MANIFEST);
    project.write("app.py", GRANT_APP);
    let interpreter = python_for(minor);
    let mut dev = Dev::start(
        &project,
        &[
            ("DATABASE_URL", url.as_str()),
            (
                "BLASTIT_PYTHON",
                interpreter.to_str().expect("a UTF-8 interpreter path"),
            ),
        ],
    );
    let dev = StopOnDrop(&mut dev);
    dev.0.wait_ready("/a/env");

    // Zero credentials: the answer is the worker's whole environment.
    for (route, method) in [("a", "GET"), ("b", "POST")] {
        let answer = dev.0.json_request(method, &format!("/{route}/env"));
        let database = answer["env"]["DATABASE_URL"]
            .as_str()
            .unwrap_or_else(|| panic!("route {route} was not handed the rendered URL: {answer}"));
        assert!(
            !database.contains(&secret),
            "route {route} can read the real database password: {database}"
        );
        assert!(
            database.contains("host=") && !database.contains("real-user"),
            "route {route} was handed the local endpoint: {database}"
        );
        assert!(
            answer["env"]["BLASTIT_PYTHON"].is_null(),
            "a BLASTIT_* variable reached route {route}: {answer}"
        );
    }

    // The trait's grants answer for **both** views: neither declares one.
    for (method, path) in [
        ("GET", "/a/read"),
        ("GET", "/a/write"),
        ("POST", "/b/read"),
        ("POST", "/b/write"),
    ] {
        let response = dev.0.request(method, path);
        assert_eq!(
            response.status,
            200,
            "{method} {path} runs through the trait's grant: {}\n{}",
            response.body,
            dev.0.text()
        );
    }

    // An ungranted statement and an ungranted column are refused at runtime **in
    // each view**, and the request that asked for one is a server error.
    for (view, prefix, method) in [("read", "/a", "GET"), ("write", "/b", "POST")] {
        for (path, needle) in [
            ("deny_statement", "FROM orders WHERE id = $?"),
            ("deny_column", "cost FROM products WHERE id = $?"),
        ] {
            let response = dev.0.request(method, &format!("{prefix}/{path}"));
            assert_eq!(
                response.status,
                500,
                "{needle} in view {view} must fail the request: {}\n{}",
                response.body,
                dev.0.text()
            );
            let line = wait_for_denial(dev.0, needle, view);
            assert!(
                line.contains("  db  parse  "),
                "the denial names the proxy and the parse kind: {line}"
            );
            assert!(
                !line.contains("= 7") && !line.contains("'7'"),
                "a parameter value reached the log: {line}"
            );
        }
    }

    // The refused view still serves its grant and the sibling is untouched.
    assert_eq!(dev.0.get("/a/read").status, 200, "{}", dev.0.text());
    assert_eq!(
        dev.0.request("POST", "/b/read").status,
        200,
        "{}",
        dev.0.text()
    );

    // The proxy really reached a database — granted statements forwarded, denied
    // ones never sent — and it authenticated with the operator's own user.
    let statements = server.statements();
    assert!(
        statements
            .iter()
            .any(|statement| statement.contains("INSERT INTO products")),
        "the write reached the upstream: {statements:?}\n{}",
        dev.0.text()
    );
    assert!(
        !statements
            .iter()
            .any(|statement| statement.contains("orders") || statement.contains("cost")),
        "a denied statement reached the upstream: {statements:?}"
    );
    assert!(
        server
            .startups()
            .iter()
            .any(|startup| startup.user == "real-user"),
        "dbproxy authenticated with the proxy's own credential: {:?}",
        server.startups()
    );
}

/// §2/§4: a `TMPDIR` of 108+ bytes and no `$XDG_RUNTIME_DIR` does not stop
/// `blastit dev` from serving a postgres view.
///
/// An `AF_UNIX` path holds at most 107 bytes, and the dbproxy socket sits at
/// `<runtime root>/views/<n>/.s.PGSQL.<port>`, so a root made under a deep
/// `TMPDIR` used to end the boot with `path must be shorter than SUN_LEN`. The
/// root now moves under `/tmp`, still private, and is gone once the boot ends.
#[cfg(feature = "python")]
#[test]
fn a_long_tmpdir_does_not_break_the_dev_postgres_socket() {
    use pg_upstream::PgUpstream;

    let server = PgUpstream::start();
    let url = format!(
        "postgresql://real-user:s3cr3t@127.0.0.1:{}/shop?sslmode=disable",
        server.port()
    );
    let project = Project::new("long-tmp");
    project.write("Blastfile", GRANT_MANIFEST);
    project.write("app.py", GRANT_APP);
    // Grow `TMPDIR` until a socket below it no longer fits an `AF_UNIX` path,
    // using the same `SocketAddrUnix::new` call the real bind makes.
    let mut tmp = project.path("tmp");
    while rustix::net::SocketAddrUnix::new(tmp.join(".s.PGSQL.65535").as_path()).is_ok() {
        tmp = tmp.join("a-deliberately-long-directory-name");
    }
    blastit_testkit::fs::create_dirs(&tmp).expect("the long TMPDIR");
    let interpreter = python_for("3.13");
    let before = dev_roots::snapshot();
    let mut dev = Dev::start(
        &project,
        &[
            ("DATABASE_URL", url.as_str()),
            ("TMPDIR", tmp.to_str().expect("a UTF-8 TMPDIR")),
            (
                "BLASTIT_PYTHON",
                interpreter.to_str().expect("a UTF-8 interpreter path"),
            ),
        ],
    );
    let dev = StopOnDrop(&mut dev);
    dev.0.wait_ready("/a/env");
    assert_eq!(dev.0.get("/a/read").status, 200, "{}", dev.0.text());

    // The pid after the wait: a launch that lost its port was relaunched.
    let pid = dev.0.child.id();
    dev_roots::created_by(&before, pid);
    assert!(
        std::fs::read_dir(&tmp).expect("the long TMPDIR").count() == 0,
        "the long TMPDIR must stay untouched"
    );

    dev.0.stop();
    let leftover = dev_roots::created_since(&before, pid);
    assert!(
        leftover.is_empty(),
        "the runtime root outlived the boot: {leftover:?}"
    );
}

// ---------------------------------------------------------------------------
// §2/§4: the host-interpreter rules, verbatim.
// ---------------------------------------------------------------------------

/// The interpreter for `minor`, from `BLASTIT_TEST_PYTHON_<digits>`, `uv`, then
/// `PATH` — canonicalized, so a venv's own `bin/python` resolves to its base.
#[cfg(feature = "python")]
fn python_for(minor: &str) -> PathBuf {
    let digits = minor.replace('.', "");
    if let Some(path) = std::env::var_os(format!("BLASTIT_TEST_PYTHON_{digits}")) {
        let path = PathBuf::from(path);
        assert!(
            path.is_file(),
            "BLASTIT_TEST_PYTHON_{digits} ({}) is not a file",
            path.display()
        );
        return std::fs::canonicalize(&path).unwrap_or(path);
    }
    if let Some(path) = exec::uv_find(minor) {
        return std::fs::canonicalize(&path).unwrap_or(path);
    }
    let named = PathBuf::from(format!("python{minor}"));
    let from_path = std::env::var_os("PATH").and_then(|path| {
        std::env::split_paths(&path)
            .map(|directory| directory.join(&named))
            .find(|candidate| candidate.is_file())
    });
    from_path.unwrap_or_else(|| {
        panic!(
            "no CPython {minor} interpreter: install it with `uv python install {minor}` or set \
             BLASTIT_TEST_PYTHON_{digits} to its path"
        )
    })
}

/// Writes an executable regular file: stage 0 reads names and versions, never
/// executes the interpreter it refuses.
#[cfg(feature = "python")]
fn executable(project: &Project, relative: &str) -> PathBuf {
    let path = project.path(relative);
    exec::write_executable(&path, b"");
    path
}

/// §2: an unusable interpreter is refused by its own sentence — an unsupported
/// minor, a free-threaded build, and every value of `BLASTIT_PYTHON` a shell can
/// spell (absolute and relative) are three boots, one contract.
#[cfg(feature = "python")]
#[test]
fn an_unusable_interpreter_is_refused_with_its_documented_sentence() {
    let project = Project::new("py-refusals");
    project.write("Blastfile", PARALLEL_MANIFEST);
    project.write("app.py", PARALLEL_APP);

    let old = executable(&project, "py312/bin/python3.12");
    let outcome = run_dev(
        &project,
        &[("BLASTIT_PYTHON", old.to_str().expect("a UTF-8 path"))],
    );
    outcome.refused_with("an unsupported minor must refuse the boot");
    let sentence = format!(
        "blastit dev: CPython 3.12 at {} is not supported for WSGI views (CPython 3.13, 3.14, 3.15 and 3.16 are supported; Python 3.12+ runs blastit check, fmt, and fold): run uv python install 3.15 && uv venv --python 3.15 --clear && uv sync",
        old.display()
    );
    assert!(
        outcome.stderr.lines().any(|line| line == sentence),
        "the refusal is the documented sentence `{sentence}`:\n{}",
        outcome.stderr
    );

    let free = executable(&project, "pyt/bin/python3.14t");
    let outcome = run_dev(
        &project,
        &[("BLASTIT_PYTHON", free.to_str().expect("a UTF-8 path"))],
    );
    outcome.refused_with("a free-threaded interpreter must refuse the boot");
    let sentence = format!(
        "blastit dev: CPython 3.14t at {} is free-threaded and cannot serve WSGI views; reinstall it without --free-threaded (uv python install cpython-3.15)",
        free.display()
    );
    assert!(
        outcome.stderr.lines().any(|line| line == sentence),
        "the refusal is the documented sentence `{sentence}`:\n{}",
        outcome.stderr
    );

    let venv = project.path(".venv");
    let missing = project.path("missing/python3.14");
    for value in [missing.to_str().expect("a UTF-8 path"), "bin/python3"] {
        let outcome = run_dev(&project, &[("BLASTIT_PYTHON", value)]);
        outcome.refused_with(&format!("`BLASTIT_PYTHON={value}` must refuse the boot"));
        let expected = format!(
            "blastit dev: BLASTIT_PYTHON ({value}) is not an executable file; unset \
             BLASTIT_PYTHON, or point it at {}/bin/python3",
            venv.display()
        );
        assert!(
            outcome.stderr.contains(&expected),
            "the refusal is the documented sentence `{expected}`:\n{}",
            outcome.stderr
        );
    }
}

/// A FIFO at `path`. A pin reader that opened it would block until a writer came,
/// so the refusal must decide from its metadata alone.
#[cfg(feature = "python")]
fn make_fifo(path: &Path) {
    let status = Command::new("mkfifo")
        .arg(path)
        .status()
        .expect("mkfifo runs");
    assert!(status.success(), "mkfifo {}", path.display());
}

/// The unsupported-minor refusal names the pin steps only when a file in the
/// Blastfile's own directory pins the minor: `.python-version` or `requires-python`
/// does. A parent directory's pin, another minor's pin, a FIFO where the pin file
/// should be, and a `requires-python` that names other minors do not, and the plain
/// fix stays one sentence.
#[cfg(feature = "python")]
#[test]
fn an_unsupported_minor_names_the_pin_steps_only_when_the_project_pins_it() {
    let project = Project::new("py-pin");
    project.write("service/Blastfile", PARALLEL_MANIFEST);
    project.write("service/app.py", PARALLEL_APP);
    let service = project.path("service");
    let old = executable(&project, "py312/bin/python3.12");
    let env = [("BLASTIT_PYTHON", old.to_str().expect("a UTF-8 path"))];
    let refusal = |fix: &str| {
        format!(
            "blastit dev: CPython 3.12 at {} is not supported for WSGI views (CPython 3.13, 3.14, \
             3.15 and 3.16 are supported; Python 3.12+ runs blastit check, fmt, and fold): {fix}",
            old.display()
        )
    };
    let plain = refusal("run uv python install 3.15 && uv venv --python 3.15 --clear && uv sync");
    let pinned = "run uv python install 3.15 && uv python pin 3.15 && uv venv --python 3.15 --clear && uv sync";
    let check = |case: &str, sentence: &str| {
        let outcome = run_dev_at(&service, &env, NO_RELOAD);
        outcome.refused_with(&format!("{case}: the boot must refuse"));
        assert!(
            outcome.stderr.lines().any(|line| line == sentence),
            "{case}: the refusal is the documented sentence `{sentence}`:\n{}",
            outcome.stderr
        );
    };
    let remove = |relative: &str| {
        std::fs::remove_file(project.path(relative)).expect("a fixture file");
    };

    check("no pin", &plain);

    // The parent directory's pin is not this project's: the Blastfile's directory decides.
    project.write(".python-version", "3.12\n");
    check("a parent directory's pin", &plain);
    remove(".python-version");

    // Another minor, pinned here, does not name 3.12.
    project.write("service/.python-version", "3.13\n");
    check("another minor's pin", &plain);
    remove("service/.python-version");

    // A FIFO is not a pin file: the refusal reads its metadata and never opens it.
    make_fifo(&project.path("service/.python-version"));
    check("a FIFO where the pin file is", &plain);
    remove("service/.python-version");

    // The optional `cpython@` prefix still names the minor.
    project.write("service/.python-version", "cpython@3.12\n");
    check(
        ".python-version",
        &refusal(&format!(
            "{pinned} # uv python pin rewrites .python-version, which names 3.12"
        )),
    );
    remove("service/.python-version");

    project.write(
        "service/pyproject.toml",
        "[project]\nrequires-python = \">=3.12\"\n",
    );
    check(
        "requires-python",
        &refusal(&format!(
            "{pinned} # if pyproject.toml's requires-python names 3.12, set it to \">=3.13\" so uv sync keeps 3.13 or newer"
        )),
    );

    project.write("service/.python-version", "3.12\n");
    check(
        "both files",
        &refusal(&format!(
            "{pinned} # uv python pin rewrites .python-version, which names 3.12; if pyproject.toml's requires-python names 3.12, set it to \">=3.13\" so uv sync keeps 3.13 or newer"
        )),
    );
    remove("service/.python-version");

    project.write(
        "service/pyproject.toml",
        "[project]\nrequires-python = \">=3.13\"\n",
    );
    check("requires-python naming other minors", &plain);
}

/// §2/§4: two WSGI views of one project import the module the **project venv**
/// provides, and a view route really answers four requests at once.
#[cfg(feature = "python")]
const PARALLEL_MANIFEST: &str = "\
app \"app\"
entrypoint python \"app:app\"

view app regex '.*' {}
";

/// 200 ms in `time.sleep` (which releases the GIL), the last path segment back
/// as the request's own marker, and its own `t0`.
#[cfg(feature = "python")]
const PARALLEL_APP: &str = r#"
import time


def app(environ, start_response):
    t0 = time.monotonic()
    time.sleep(0.2)
    marker = environ.get("PATH_INFO", "/").rsplit("/", 1)[-1] or "root"
    body = ("wsgi:%s:%.6f" % (marker, t0)).encode()
    start_response("200 OK", [("Content-Type", "text/plain"),
                              ("Content-Length", str(len(body)))])
    return [body]
"#;

/// How far apart the app's own per-request `t0` stamps may be, in seconds.
#[cfg(feature = "python")]
const CONTENTION_SPAN: f64 = 0.100;

/// The marker and the request's own `t0` a WSGI answer carries.
#[cfg(feature = "python")]
fn wsgi_answer(response: &Response) -> Option<(&str, f64)> {
    let rest = response.body.split("wsgi:").nth(1)?;
    let mut fields = rest.split_whitespace().next()?.split(':');
    Some((fields.next()?, fields.next()?.parse().ok()?))
}
/// Asserts one `200` per request, each carrying its **own** marker, and returns
/// the four `t0`s: a swapped or shared answer is a failure, not a coincidence.
#[cfg(feature = "python")]
fn assert_wsgi_burst(what: &str, responses: &[Response]) -> Vec<f64> {
    assert_eq!(
        responses.len(),
        views::WIDTH,
        "{what}: one response per request"
    );
    let mut starts = Vec::with_capacity(responses.len());
    for (index, response) in responses.iter().enumerate() {
        assert_200(what, response);
        let (marker, t0) = wsgi_answer(response)
            .unwrap_or_else(|| panic!("{what}: request {index} carried no app body"));
        assert_eq!(
            marker,
            format!("w{index}"),
            "{what}: request {index} answered for someone else: {:?}",
            response.body
        );
        starts.push(t0);
    }
    starts
}

/// §2/§4: four concurrent 200 ms requests to one WSGI route finish well under
/// the serialized control measured in the same function, one process, and the
/// app's own stamps prove they were in flight together.
#[cfg(feature = "python")]
#[test]
fn a_threaded_wsgi_route_serves_four_requests_at_once() {
    let project = Project::new("parallel");
    project.write("Blastfile", PARALLEL_MANIFEST);
    project.write("app.py", PARALLEL_APP);
    let interpreter = python_for("3.14");
    let python = interpreter.to_str().expect("a UTF-8 interpreter path");
    let paths: Vec<String> = (0..views::WIDTH)
        .map(|index| format!("/m/w{index}"))
        .collect();

    // The control: one live request slot, four requests one at a time.
    let mut control = Dev::start(
        &project,
        &[
            ("BLASTIT_PYTHON", python),
            ("BLASTIT_MAX_WORKERS", "1"),
            ("BLASTIT_LOG_FORMAT", "json"),
        ],
    );
    let control = StopOnDrop(&mut control);
    control.0.wait_event("ready");
    let started = Instant::now();
    let mut control_bodies = Vec::with_capacity(views::WIDTH);
    for path in &paths {
        control_bodies.push(control.0.get(path));
    }
    let control_wall = started.elapsed();
    assert_wsgi_burst("wsgi control", &control_bodies);
    assert!(
        control_wall >= views::CONTROL_FLOOR,
        "the serialized control took {control_wall:?}, below the {:?} floor the fixture's own \
         sleeps set",
        views::CONTROL_FLOOR
    );
    drop(control);

    // The measured leg: a fresh boot at the scheduler's own width.
    let mut boot = Dev::start(
        &project,
        &[("BLASTIT_PYTHON", python), ("BLASTIT_LOG_FORMAT", "json")],
    );
    let boot = StopOnDrop(&mut boot);
    boot.0.wait_event("ready");
    assert!(
        boot.0.settled_spawned("app").is_empty(),
        "a lazy boot forks nothing before the first request"
    );
    let (wall, bodies) = burst(boot.0.client(), &paths);
    let starts = assert_wsgi_burst("wsgi parallel", &bodies);
    assert!(
        wall + views::CONTROL_MARGIN <= control_wall,
        "the parallel leg took {wall:?} against a serialized control of {control_wall:?}: it must \
         be at least {:?} faster (an absolute millisecond ceiling is deliberately not asserted)",
        views::CONTROL_MARGIN
    );
    let span = starts.iter().copied().fold(f64::MIN, f64::max)
        - starts.iter().copied().fold(f64::MAX, f64::min);
    assert!(
        span <= CONTENTION_SPAN,
        "the four requests entered the app within {:.1} ms of each other, more than the {:.0} ms \
         this leg allows: it would be measuring the client, not the route",
        span * 1000.0,
        CONTENTION_SPAN * 1000.0
    );
    let spawned = boot.0.settled_spawned("app");
    assert_eq!(
        spawned.len(),
        1,
        "a threaded WSGI route owns exactly one process however many requests it runs at once, \
         saw {spawned:?}"
    );
}

// ---------------------------------------------------------------------------
// §2/§6: embedded PHP — the PSR front controller, per-view grants, faults,
// `php2shell`, and the entry pin.
// ---------------------------------------------------------------------------

/// Starts a PHP boot with the probe's own pair and the JSON event stream — the
#[cfg(feature = "php")]
fn start_php(
    project: &Project,
    host: &php_host::HostPhp,
    extra: &[(&str, &str)],
    flags: &[&str],
) -> Dev {
    let libphp = host.libphp.to_string_lossy().into_owned();
    let shim_dir = host
        .shim
        .parent()
        .expect("a shim directory")
        .to_string_lossy()
        .into_owned();
    let mut env: Vec<(String, String)> = vec![
        ("BLASTIT_LIBPHP".to_owned(), libphp),
        ("BLASTIT_PHP_SHIM_DIR".to_owned(), shim_dir),
        ("BLASTIT_LOG_FORMAT".to_owned(), "json".to_owned()),
    ];
    env.extend(
        extra
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned())),
    );
    let pairs: Vec<(&str, &str)> = env
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    Dev::start_with(project, &pairs, flags)
}

/// A PSR-style project: a front controller under `public/`, a static mount of
/// the same directory, and two views with **distinct** PostgreSQL rights.
#[cfg(feature = "php")]
const PHP_GRANT_MANIFEST: &str = "\
entrypoint php \"public/index.php\"

postgres $DATABASE_URL

static \"/\" {
    root \"public\"
}

view public GET \"/read\", \"/read/*\" {
    postgres {
        select products(id, name)
    }
}

view admin POST \"/admin/write\" {
    postgres {
        select products(id, name)
        insert products(id, name)
    }
}
";

/// The static asset the mount answers without a `libphp` request.
#[cfg(feature = "php")]
const PHP_ASSET: &str = "body{color:#0b0}\n";

/// The front controller: a PSR-style router over a real PostgreSQL v3 client on
/// the route's own dbproxy socket, with `$1` binds and never an inlined literal.
#[cfg(feature = "php")]
const PHP_GRANT_APP: &str = r#"<?php
function pg_params() {
    $url = (string) getenv('DATABASE_URL');
    $query = str_contains($url, '?') ? substr($url, strpos($url, '?') + 1) : '';
    $params = [];
    foreach (explode('&', $query) as $part) {
        if (!str_contains($part, '=')) { continue; }
        [$name, $value] = explode('=', $part, 2);
        $params[$name] = urldecode($value);
    }
    return [$params['host'] ?? '/proc/self/cwd', $params['port'] ?? '5432'];
}

function pg_read($sock, $count) {
    $body = '';
    while (strlen($body) < $count) {
        $chunk = fread($sock, $count - strlen($body));
        if ($chunk === false || $chunk === '') { throw new RuntimeException('pg: closed'); }
        $body .= $chunk;
    }
    return $body;
}

function pg_until_ready($sock) {
    while (true) {
        $tag = pg_read($sock, 1);
        $length = unpack('N', pg_read($sock, 4))[1];
        $body = pg_read($sock, $length - 4);
        if ($tag === 'E') { throw new RuntimeException('pg: ' . $body); }
        if ($tag === 'Z') { return; }
    }
}

function pg($sql, ...$values) {
    [$host, $port] = pg_params();
    $sock = stream_socket_client('unix://' . $host . '/.s.PGSQL.' . $port, $errno, $errstr, 10);
    if ($sock === false) { throw new RuntimeException('pg: ' . $errstr); }
    try {
        $startup = pack('N', 196608) . "user\0blastit\0database\0app\0\0";
        fwrite($sock, pack('N', strlen($startup) + 4) . $startup);
        pg_until_ready($sock);
        $body = "\0" . $sql . "\0" . pack('n', 0);
        fwrite($sock, 'P' . pack('N', strlen($body) + 4) . $body);
        $body = "\0\0" . pack('nn', 0, count($values));
        foreach ($values as $value) { $body .= pack('N', strlen($value)) . $value; }
        $body .= pack('n', 0);
        fwrite($sock, 'B' . pack('N', strlen($body) + 4) . $body);
        fwrite($sock, 'D' . pack('N', 6) . "P\0");
        $body = "\0" . pack('N', 0);
        fwrite($sock, 'E' . pack('N', strlen($body) + 4) . $body);
        fwrite($sock, 'S' . pack('N', 4));
        pg_until_ready($sock);
    } finally {
        fclose($sock);
    }
}

$segment = basename((string) ($_SERVER['PATH_INFO'] ?? '/'));
$status = 200;
try {
    if ($segment === 'read') {
        pg('SELECT id, name FROM products WHERE id = $1', '7');
        $payload = ['ok' => true];
    } elseif ($segment === 'orders') {
        pg('SELECT id, name FROM orders WHERE id = $1', '7');
        $payload = ['ok' => true];
    } elseif ($segment === 'columns') {
        pg('SELECT id, name, cost FROM products WHERE id = $1', '7');
        $payload = ['ok' => true];
    } elseif ($segment === 'insert') {
        pg('INSERT INTO orders (id, name) VALUES ($1, $2)', '7', 'leak');
        $payload = ['ok' => true];
    } elseif ($segment === 'update') {
        pg('UPDATE products SET name = $1 WHERE id = $2', 'leak', '7');
        $payload = ['ok' => true];
    } elseif ($segment === 'write') {
        pg('INSERT INTO products (id, name) VALUES ($1, $2)', '7', 'widget');
        $payload = ['ok' => true];
    } elseif ($segment === 'env') {
        $payload = ['url' => (string) getenv('DATABASE_URL')];
    } else {
        $payload = ['app' => 'blastit-php-ok'];
    }
} catch (Throwable $err) {
    $status = 500;
    $payload = ['error' => $err->getMessage()];
}
http_response_code($status);
header('Content-Type: application/json');
echo json_encode($payload);
"#;

/// §2: the PSR front controller serves its static mount, and each view runs only
/// its own PostgreSQL grants — a compromised public view is refused on another
/// table's columns and on `INSERT`, and never reaches the upstream with either.
#[cfg(feature = "php")]
#[test]
fn a_multi_view_php_front_controller_serves_assets_and_only_its_view_grants() {
    use pg_upstream::PgUpstream;

    let host = php_host::require_host_php("PHP per-view grants");
    let server = PgUpstream::start();
    let secret = format!("php-secret-{}", std::process::id());
    let url = format!(
        "postgresql://real-user:{secret}@127.0.0.1:{}/shop?sslmode=disable",
        server.port()
    );
    let project = Project::new("php-grants");
    project.write("Blastfile", PHP_GRANT_MANIFEST);
    project.write("public/index.php", PHP_GRANT_APP);
    project.write("public/assets/app.css", PHP_ASSET);

    let mut dev = start_php(&project, &host, &[("DATABASE_URL", &url)], NO_RELOAD);
    let dev = StopOnDrop(&mut dev);

    // The static mount answers from disk: waiting on the asset is also the
    // readiness wait, and a `libphp` request would be the bug it proves against.
    dev.0.wait_ready("/assets/app.css");
    let asset = dev.0.get("/assets/app.css");
    assert_200("the static mount", &asset);
    assert!(
        asset.body.contains("body{color:#0b0}"),
        "the mount answers the file's own bytes: {:?}\n{}",
        asset.body,
        dev.0.text()
    );
    for name in ["/index.php", "/index.phtml", "/index.phar"] {
        assert_eq!(
            dev.0.get(name).status,
            404,
            "{name} is a PHP source and must be refused:\n{}",
            dev.0.text()
        );
    }
    assert!(
        dev.0.spawned_pids("public").is_empty() && dev.0.spawned_pids("admin").is_empty(),
        "a static answer must not fork a PHP worker:\n{}",
        dev.0.text()
    );

    let read = dev.0.get("/read");
    assert_200("the public read", &read);
    let write = dev.0.request("POST", "/admin/write");
    assert_200("the admin write", &write);
    assert!(
        read.body.contains("\"ok\":true") && write.body.contains("\"ok\":true"),
        "the granted read and insert must succeed:\n{}",
        dev.0.text()
    );

    // Zero credentials (§2): the rendered URL reaches the worker, the real one
    // does not.
    let env = dev.0.get("/read/env");
    assert_200("the environment probe", &env);
    assert!(
        !env.body.contains(&secret) && !env.body.contains("real-user"),
        "a real credential reached the view: {:?}",
        env.body
    );

    // A compromised public view: four ungranted statements are refused at
    // runtime, each a `500` with the documented normalised line.
    for (path, needle) in [
        ("/read/orders", "FROM orders WHERE id = $?"),
        ("/read/columns", "cost FROM products WHERE id = $?"),
        ("/read/insert", "INSERT INTO orders"),
        ("/read/update", "UPDATE products"),
    ] {
        let refused = dev.0.get(path);
        assert_eq!(
            refused.status,
            500,
            "{needle} must fail the request: {:?}\n{}",
            refused.body,
            dev.0.text()
        );
        let line = wait_for_denial(dev.0, needle, "public");
        assert!(
            line.contains("\"proxy\":\"db\"") && line.contains("\"kind\":\"parse\""),
            "the denial names the proxy and the parse kind: {line}"
        );
        assert!(
            !line.contains("= 7") && !line.contains("'widget'"),
            "a parameter value reached the log: {line}"
        );
    }

    // The denied view keeps serving its own grant and the sibling is untouched.
    assert_200("the denied view", &dev.0.get("/read"));
    assert_200("the sibling view", &dev.0.request("POST", "/admin/write"));

    let statements = server.statements();
    assert!(
        statements
            .iter()
            .any(|statement| statement.contains("INSERT INTO products")),
        "the admin view's insert reached the upstream: {statements:?}\n{}",
        dev.0.text()
    );
    assert!(
        !statements
            .iter()
            .any(|statement| statement.contains("orders")
                || statement.contains("cost")
                || statement.contains("UPDATE")),
        "a statement only the public view sent reached the upstream: {statements:?}"
    );
    assert!(
        server
            .startups()
            .iter()
            .any(|startup| startup.user == "real-user"),
        "dbproxy authenticated with the proxy's own credential: {:?}",
        server.startups()
    );

    // `served: HTTP/1.1 200 OK` plus the library path is the evidence line
    // `make rs-test-php-image` greps: a leg that skipped prints no `served:`.
    println!(
        "served: HTTP/1.1 200 OK (libphp {}) — the mount answered the asset and refused the \
         sources, `public` ran only its `$1` read, `admin` its insert, four denials were logged \
         normalised, and no credential reached a worker",
        host.libphp.display()
    );
}

/// The fault-isolation route: `prefork` warms the pool's one slot.
#[cfg(feature = "php")]
const PHP_FAULT_MANIFEST: &str = "\
entrypoint php \"public/index.php\"

view app regex '.*' {
    prefork
}
";

/// The fault page: `/crash-exit` and `/crash-fatal` bail out of their own
/// request. The busy loop is deliberate: `CLOCK_PROCESS_CPUTIME_ID` reports whole
/// ticks, and a script that returns immediately can measure `0`.
#[cfg(feature = "php")]
const PHP_FAULT_APP: &str = r#"<?php
$segment = basename((string) ($_SERVER['PATH_INFO'] ?? '/'));
header('Content-Type: text/plain');
if ($segment === 'crash-exit') {
    for ($i = 0; $i < 500000; $i++) { $x = $i * $i; }
    exit(0);
}
if ($segment === 'crash-fatal') {
    for ($i = 0; $i < 500000; $i++) { $x = $i * $i; }
    trigger_error('blastit fatal', E_USER_ERROR);
}
if (isset($_GET['m'])) { usleep(200000); }
echo 'blastit-php-ok php:' . ($_GET['m'] ?? 'none') . ':' . getmypid() . "\n";
"#;

/// §2: `exit()` and a fatal are contained in their own request — a `bailed`
/// outcome, never a `200`, a `502` or a `view_died` — the pool keeps its one
/// slot, and the next request is served by a fresh worker.
#[cfg(feature = "php")]
#[test]
fn a_php_exit_and_a_fatal_recover_without_dropping_the_pool() {
    let host = php_host::require_host_php("PHP fault isolation");
    let project = Project::new("php-faults");
    project.write("Blastfile", PHP_FAULT_MANIFEST);
    project.write("public/index.php", PHP_FAULT_APP);
    let mut dev = start_php(&project, &host, &[("BLASTIT_MAX_WORKERS", "1")], NO_RELOAD);
    let dev = StopOnDrop(&mut dev);
    dev.0.wait_ready("/");
    let warmed = dev.0.settled_spawned("app");
    assert_eq!(
        warmed.len(),
        1,
        "`prefork` warms exactly the pool's one slot: {warmed:?}"
    );
    let mut respawned: Vec<(u32, u32)> = Vec::new();

    for (path, what) in [("/crash-exit", "exit()"), ("/crash-fatal", "a fatal")] {
        let before = dev.0.live_view_pids();
        assert_eq!(before.len(), 1, "{what}: one live slot: {before:?}");
        let crashed_pid = before[0];
        let crashed = dev.0.get(path);
        assert!(
            crashed.status >= 500 && !crashed.body.contains("view_died"),
            "{what}: a contained bailout is a `5xx`, never `view_died`: {:?}\n{}",
            crashed.body,
            dev.0.text()
        );
        let event = dev.0.wait_event_mentioning("request", path);
        assert_eq!(
            event["status"], crashed.status,
            "{what}: the event agrees with the wire: {event}"
        );
        assert!(
            event["outcome"] == "bailed",
            "{what}: a handler that never returned is `bailed`: {event}"
        );
        let after = dev.0.get("/");
        assert_eq!(
            after.status,
            200,
            "{what}: the next request must be served: {:?}\n{}",
            after.body,
            dev.0.text()
        );
        let deadline = Instant::now() + BOOT_TIMEOUT;
        while proc::in_proc(crashed_pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            !proc::in_proc(crashed_pid),
            "{what}: the crashed worker {crashed_pid} is still in `/proc`:\n{}",
            dev.0.text()
        );
        let live = dev.0.live_view_pids();
        assert_eq!(
            live.len(),
            1,
            "{what}: the pool keeps exactly its one slot, live {live:?}:\n{}",
            dev.0.text()
        );
        assert_ne!(
            live[0], crashed_pid,
            "{what}: the slot must be fresh: {live:?}"
        );
        respawned.push((crashed_pid, live[0]));
    }

    let spawned = dev.0.settled_spawned("app").len();
    assert!(
        spawned >= 3,
        "`prefork` plus one worker per crash is at least three spawns, saw {spawned}:\n{}",
        dev.0.text()
    );
    for (retired, fresh) in &respawned {
        eprintln!("php faults: retired pid {retired} respawned pid {fresh}");
    }
}

/// The pid and marker a `PHP_FAULT_APP` answer carries (`php:<marker>:<pid>`),
/// asserted per request so a shared or swapped answer cannot pass.
#[cfg(feature = "php")]
fn php_pids(what: &str, responses: &[Response]) -> Vec<u32> {
    assert_eq!(
        responses.len(),
        views::WIDTH,
        "{what}: one response per request"
    );
    responses
        .iter()
        .enumerate()
        .map(|(index, response)| {
            assert_200(what, response);
            let rest = response
                .body
                .split("php:")
                .nth(1)
                .unwrap_or_else(|| panic!("{what}: request {index} carried no pid"));
            let (marker, rest) = rest.split_once(':').expect("a marker and a pid");
            assert_eq!(
                marker,
                format!("p{index}"),
                "{what}: request {index} answered for someone else"
            );
            rest.split_whitespace()
                .next()
                .and_then(|pid| pid.parse().ok())
                .unwrap_or_else(|| panic!("{what}: no pid in {:?}", response.body))
        })
        .collect()
}

/// §6 sizing: `BLASTIT_MAX_VIEW_PROCESSES` really bounds one view's live
/// processes — four concurrent 200 ms requests under a cap of two run on exactly
/// two processes, in two waves, and `init` forked no third worker.
#[cfg(feature = "php")]
#[test]
fn the_view_process_cap_bounds_one_views_pool() {
    let host = php_host::require_host_php("PHP view-process cap");
    let project = Project::new("php-view-cap");
    project.write("Blastfile", PHP_FAULT_MANIFEST);
    project.write("public/index.php", PHP_FAULT_APP);
    let paths: Vec<String> = (0..views::WIDTH)
        .map(|index| format!("/php?m=p{index}"))
        .collect();
    let mut dev = start_php(
        &project,
        &host,
        &[
            ("BLASTIT_MAX_WORKERS", "4"),
            ("BLASTIT_MAX_VIEW_PROCESSES", "2"),
        ],
        NO_RELOAD,
    );
    let dev = StopOnDrop(&mut dev);
    dev.0.wait_event("ready");

    let (wall, bodies) = burst(dev.0.client(), &paths);
    let pids = php_pids("php cap", &bodies);
    let mut workers = pids.clone();
    workers.sort_unstable();
    workers.dedup();
    assert_eq!(
        workers.len(),
        2,
        "BLASTIT_MAX_VIEW_PROCESSES=2 must bound the pool to two processes, saw {workers:?}"
    );
    assert_eq!(
        dev.0.settled_spawned("app"),
        workers,
        "init forked exactly the two workers that answered, no more"
    );
    // The fixture's own sleep makes the cap visible in time as well as in pids:
    // two processes cannot answer four 200 ms requests in one wave.
    assert!(
        wall >= Duration::from_millis(400),
        "four 200 ms requests over a two-process cap took {wall:?}, inside one wave"
    );
}

/// The `php2shell`/CGI route: a GET endpoint and a `form` POST endpoint, so a
/// body that reaches `$_POST` can be told apart from one that reaches PHP's
/// interpreter settings.
#[cfg(feature = "php")]
const PHP_INJECTION_MANIFEST: &str = "\
entrypoint php \"public/index.php\"

view app {
    GET \"/*\"
    POST \"/*\" {
        body form
    }
}
";

/// What the front controller reports: the interpreter settings a CGI argument
/// injection would rewrite, the proxy variables, and the form value it received.
/// `allow_url_include` is absent: PHP 8.0 removed the setting.
#[cfg(feature = "php")]
const PHP_INJECTION_APP: &str = r#"<?php
$post = $_POST;
echo json_encode([
    'argv' => $_SERVER['argv'] ?? [],
    'query' => (string) ($_SERVER['QUERY_STRING'] ?? ''),
    'proxy' => (string) getenv('HTTP_PROXY') . (string) getenv('http_proxy'),
    'auto_prepend_file' => (string) ini_get('auto_prepend_file'),
    'auto_append_file' => (string) ini_get('auto_append_file'),
    'post_x' => isset($post['x']) ? $post['x'] : 'absent',
]);
"#;

/// §2: `php2shell`'s class is request data reaching PHP's interpreter, and the
/// embedded SAPI has no CGI argument surface at all — so a query string, headers
/// and a form body stay data over the real SAPI.
#[cfg(feature = "php")]
#[test]
fn a_php_request_cannot_become_interpreter_arguments_or_a_proxy() {
    let host = php_host::require_host_php("PHP php2shell immunity");
    let project = Project::new("php2shell");
    project.write("Blastfile", PHP_INJECTION_MANIFEST);
    project.write("public/index.php", PHP_INJECTION_APP);
    // The canary a prepend would run: the payload names this **existing** file.
    project.write("public/prelude.php", "<?php echo \"PREPENDED-RAN\\n\";\n");
    let prelude = project.path("public/prelude.php").display().to_string();
    let mut dev = start_php(&project, &host, &[], NO_RELOAD);
    let dev = StopOnDrop(&mut dev);
    dev.0.wait_ready("/");

    // The CVE-2024-4577 shape (`%AD` is a soft hyphen on Windows code pages, the
    // byte that made a CGI query string into `-d` flags), a plain `-d` string,
    // and the proxy/header vectors. Both `-d` vectors name a file that exists, so
    // "it never ran" is a witness and not a tautology.
    let vectors: Vec<(String, &str)> = vec![
        (format!("/?%ADd+-d+auto_prepend_file%3D{prelude}"), ""),
        (format!("/?-d+auto_prepend_file%3D{prelude}"), ""),
        (
            "/".to_owned(),
            "Proxy: http://127.0.0.1:1\r\nProxy-Authorization: Basic Zm9vOmJhcg==",
        ),
    ];
    for (target, extra) in &vectors {
        let headers: Vec<(&str, &str)> = if extra.is_empty() {
            Vec::new()
        } else {
            extra
                .split("\r\n")
                .filter_map(|line| line.split_once(": "))
                .collect()
        };
        let response = views::request_with(dev.0.port, "GET", target, &headers, None)
            .unwrap_or_else(|| panic!("no answer to GET {target}:\n{}", dev.0.text()));
        assert_200(&format!("GET {target}"), &response);
        assert_injection_free(&response.body, target, dev.0);
    }

    // The same payload in a form body: it must arrive as `$_POST` data and never
    // as an interpreter setting.
    let form = format!("x=-d+auto_prepend_file%3D{prelude}");
    let response = views::request_with(
        dev.0.port,
        "POST",
        "/post",
        &[("Content-Type", "application/x-www-form-urlencoded")],
        Some(&form),
    )
    .unwrap_or_else(|| panic!("no answer to the form post:\n{}", dev.0.text()));
    assert_200("the form post", &response);
    assert!(
        response.body.contains("-d auto_prepend_file="),
        "the body must reach `$_POST` as data: {:?}",
        response.body
    );
    assert_injection_free(&response.body, "the form body", dev.0);
}

/// Asserts one `php2shell` answer: no `-d` argument surface, no proxy variable,
/// and the planted prepend file never ran.
#[cfg(feature = "php")]
fn assert_injection_free(body: &str, what: &str, dev: &Dev) {
    for (field, expected) in [
        ("\"argv\":[]", "the SAPI passes no argv"),
        ("\"proxy\":\"\"", "no `HTTP_PROXY` reaches the worker"),
        ("\"auto_prepend_file\":\"\"", "no `auto_prepend_file`"),
        ("\"auto_append_file\":\"\"", "no `auto_append_file`"),
    ] {
        assert!(
            body.contains(field),
            "{what}: {expected} ({field} missing): {body:?}\n{}",
            dev.text()
        );
    }
    assert!(
        !body.contains("PREPENDED-RAN"),
        "{what}: the payload named a file that exists and it ran: {body:?}"
    );
}

/// §6: an entry script rewritten **in place** (the same inode, the same size:
/// `cp`, `tar -x`, a deploy script) moves `st_ctime`, so the boot's record is
/// gone — the route refuses with the documented sentence until a restart.
#[cfg(feature = "php")]
#[test]
fn a_php_entry_rewritten_in_place_is_refused_until_a_restart() {
    use std::os::unix::fs::MetadataExt;

    let host = php_host::require_host_php("PHP entry pin");
    let project = Project::new("php-entry-pin");
    project.write("Blastfile", PHP_FAULT_MANIFEST);
    let entry = project.write("public/index.php", PHP_FAULT_APP);
    let pinned = std::fs::metadata(&entry).expect("the entry's metadata");
    let mut dev = start_php(&project, &host, &[], NO_RELOAD);
    let dev = StopOnDrop(&mut dev);
    dev.0.wait_ready("/users/42");
    let served = dev.0.get("/users/42");
    assert_200("an untouched entry", &served);
    assert!(
        served.body.contains("blastit-php-ok"),
        "an untouched tree serves its own entry: {:?}",
        served.body
    );

    // The rewrite: the **same** inode, the same size, another script.
    let original = std::fs::read(&entry).expect("the recorded page");
    let mut decoy = String::from("<?php echo \"IN-PLACE-DECOY-RAN\\n\"; //");
    while decoy.len() < original.len() {
        decoy.push('x');
    }
    assert_eq!(
        decoy.len(),
        original.len(),
        "the decoy must be the same length, or st_size alone would catch it"
    );
    // Cross the kernel's coarse timestamp tick before rewriting.
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(&entry, &decoy).expect("rewriting the entry in place");
    let rewritten = std::fs::metadata(&entry).expect("the rewritten entry's metadata");
    assert_eq!(
        (rewritten.dev(), rewritten.ino()),
        (pinned.dev(), pinned.ino()),
        "a write in place must keep the inode"
    );
    assert_ne!(
        (rewritten.ctime(), rewritten.ctime_nsec()),
        (pinned.ctime(), pinned.ctime_nsec()),
        "a write in place must move st_ctime, or this leg measures the clock tick"
    );

    let refused = dev.0.get("/users/42");
    assert!(
        refused.status >= 500,
        "an entry rewritten in place must be refused, not served: {:?}\n{}",
        refused.body,
        dev.0.text()
    );
    assert!(
        !refused.body.contains("IN-PLACE-DECOY-RAN") && !refused.body.contains("blastit-php-ok"),
        "the in-place decoy ran, or the refusal answered with the app's own body: {:?}",
        refused.body
    );
    let deadline = Instant::now() + BOOT_TIMEOUT;
    loop {
        let logged = dev.0.text();
        if logged.contains(&entry.display().to_string())
            && logged.contains("changed since this boot recorded it")
            && logged.contains("restart blastit to run the file as it is now")
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the worker never named the entry that moved and the fix: {logged:?}\n{}",
            dev.0.text()
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    // The fix the sentence names: put the page back (in place) and restart.
    std::fs::write(&entry, PHP_FAULT_APP).expect("restoring the page in place");
    dev.0.stop();
    let mut fresh = start_php(&project, &host, &[], NO_RELOAD);
    let fresh = StopOnDrop(&mut fresh);
    fresh.0.wait_ready("/users/42");
    assert_200("the restored page", &fresh.0.get("/users/42"));
}

// ---------------------------------------------------------------------------
// §2: a standalone SPA — files, ETag/304, SPA history, and the confinement that
// blocks traversal, symlinks, dotfiles and source leaks, on a host with neither
// Python nor PHP reachable.
// ---------------------------------------------------------------------------

/// §2: a standalone SPA serves its files with the documented cache and
/// conditional answers, a deep link from the shell, and every confined refusal.
#[cfg(feature = "static")]
#[test]
fn a_standalone_spa_serves_immutable_assets_and_confines_every_refusal() {
    let project = Project::new("spa");
    project.write("Blastfile", SPA_MANIFEST);
    write_spa(&project.dir);

    // No interpreter is reachable: `PATH` names a directory that does not exist.
    let mut dev = Dev::start(&project, &[("PATH", "/nonexistent")]);
    let dev = StopOnDrop(&mut dev);
    dev.0.wait_ready("/");
    let banner = dev.0.text();
    assert!(
        banner.contains(&format!("http://127.0.0.1:{}", dev.0.port)),
        "the banner names a clickable address: {banner}"
    );
    assert!(
        banner.contains("0 routes"),
        "a `static` mount is not a route: {banner}"
    );

    // The exact file: its bytes, the year-long immutable cache, and an `ETag`.
    let bundle = dev.0.raw("GET", "/assets/app.9f3c.js", &[]);
    assert_eq!(bundle.status, 200, "the bundle: {}", dev.0.text());
    assert_eq!(
        bundle.header("cache-control"),
        Some("public, max-age=31536000, immutable"),
        "a fingerprint earns the year: {:?}",
        bundle.head
    );
    let etag = bundle.header("etag").expect("a strong ETag").to_owned();
    assert!(
        etag.starts_with('"') && etag.ends_with('"') && etag.len() > 2,
        "the ETag is a quoted strong validator: {etag}"
    );

    // `HEAD` answers the `GET` head with no body, and `If-None-Match` is the
    // `304` with the validator repeated and no body.
    let cached = dev.0.raw(
        "GET",
        "/assets/app.9f3c.js",
        &[("If-None-Match", etag.as_str())],
    );
    assert_eq!(
        cached.status,
        304,
        "a matching ETag revalidates: {}",
        dev.0.text()
    );
    assert!(cached.body.is_empty(), "a `304` carries no body");
    assert_eq!(
        cached.header("etag"),
        Some(etag.as_str()),
        "the `304` repeats the validator: {:?}",
        cached.head
    );

    // `HEAD` wherever `GET` is (`docs/reference/blastfile.md`): the asset
    // answers the same `Content-Length` and `ETag` with no body, and the SPA
    // fallback answers a `HEAD` too.
    let head = dev.0.raw("HEAD", "/assets/app.9f3c.js", &[]);
    assert_eq!(head.status, 200, "HEAD on the bundle: {}", dev.0.text());
    assert!(head.body.is_empty(), "HEAD carries no body");
    assert_eq!(
        head.header("content-length"),
        bundle.header("content-length"),
        "HEAD promises the GET's length"
    );
    assert_eq!(
        head.header("etag"),
        Some(etag.as_str()),
        "HEAD repeats the ETag"
    );
    let head_link = dev.0.raw("HEAD", "/dashboard/settings", &[]);
    assert_eq!(head_link.status, 200, "HEAD on the shell: {}", dev.0.text());
    assert!(head_link.body.is_empty(), "a HEAD fallback carries no body");

    // SPA history: a deep link nothing names answers the shell, and the shell is
    // `no-cache` — a hashed URL is never matched against the cache rule.
    for deep in ["/dashboard/settings", "/orders/42"] {
        let answer = dev.0.raw("GET", deep, &[]);
        assert_eq!(answer.status, 200, "deep link {deep}: {}", dev.0.text());
        assert!(
            answer.body.contains("blastit-spa-shell"),
            "deep link {deep} answers the SPA shell: {:?}",
            answer.body
        );
        assert_eq!(
            answer.header("cache-control"),
            Some("no-cache"),
            "the fallback shell revalidates: {:?}",
            answer.head
        );
    }
    let root = dev.0.raw("GET", "/", &[]);
    assert_eq!(root.status, 200, "/: {}", dev.0.text());
    assert_eq!(
        root.header("cache-control"),
        Some("no-cache"),
        "a directory index revalidates: {:?}",
        root.head
    );

    // Only an exact file the pattern matches earns the year: the deeper chunk
    // does (`"/assets/*"` crosses `/`), the original does not.
    let chunk = dev.0.raw("GET", "/assets/chunks/vendor.abc.js", &[]);
    assert_eq!(
        chunk.header("cache-control"),
        Some("public, max-age=31536000, immutable"),
        "a quoted pattern crosses `/`: {:?}",
        chunk.head
    );
    let report = dev.0.raw("GET", "/report.txt", &[]);
    assert_eq!(report.status, 200, "the original: {}", dev.0.text());
    assert!(
        !report
            .header("cache-control")
            .unwrap_or_default()
            .contains("immutable"),
        "a file the pattern does not match is not year-cached: {:?}",
        report.head
    );

    // A mount's `fallback` answers only `GET`/`HEAD`: another method is refused.
    let refused_method = dev.0.raw("POST", "/dashboard/settings", &[]);
    assert!(
        matches!(refused_method.status, 404 | 405),
        "a POST to a fallback path is refused: {}",
        dev.0.text()
    );

    // The `.well-known` exemption is one segment deep: an ACME token is served,
    // `.well-known/.env` is a dotfile like any other.
    let token = dev
        .0
        .raw("GET", "/.well-known/acme-challenge/token-42", &[]);
    assert_eq!(token.status, 200, "an ACME token: {}", dev.0.text());
    let hidden_env = dev.0.raw("GET", "/.well-known/.env", &[]);
    assert_eq!(
        hidden_env.status,
        404,
        "`.well-known/.env` is still a dotfile: {}",
        dev.0.text()
    );
    let published = dev.0.raw("GET", "/.well-known/security.txt", &[]);
    assert_eq!(
        published.status,
        200,
        "`.well-known` is the one dotfile a mount publishes: {}",
        dev.0.text()
    );
    assert!(
        published.body.contains("ops@example.test"),
        "the published document is its own bytes"
    );

    // Every refusal is final with its **documented** status; no body may carry a
    // planted canary.
    let hostname = std::fs::read_to_string("/etc/hostname").unwrap_or_default();
    let canaries = [
        "postgres://leak",
        "well-known-leak",
        "source-leak",
        hostname.trim(),
    ];
    for (target, status, what) in [
        ("/../etc/passwd", 400, "a `..` segment"),
        ("/.env", 404, "a dotfile"),
        ("/redirect.js", 404, "a symlink out of the root"),
        ("/console.php", 404, "a `.php` source"),
    ] {
        let refused = dev.0.raw("GET", target, &[]);
        let body = refused.body.clone();
        assert_eq!(
            refused.status,
            status,
            "{what} must be `{status}`, not `{}`: {body}\n{}",
            refused.status,
            dev.0.text()
        );
        assert!(
            !body.contains("blastit-spa-shell"),
            "{what} answered with the SPA fallback"
        );
        for canary in canaries.iter().filter(|canary| !canary.is_empty()) {
            assert!(!body.contains(canary), "{what} leaked `{canary}`: {body}");
        }
    }
}

/// §2/§6: both documented static backends — `openat2` and the per-segment `Walk`
/// — serve the same bytes and make the same refusals, through the
/// `blastit-view-static::StaticRoot::open_with` seam.
#[cfg(feature = "static")]
#[test]
fn both_static_backends_serve_the_same_bytes_and_the_same_refusals() {
    let project = Project::new("static-backends");
    write_spa(&project.dir);
    static_assets::assert_parity(&project.dir);
}

// ---------------------------------------------------------------------------
// §4: live reload — a `.py` save, a `Blastfile` save that does not parse, the
// interpreter's own preflight sentence, and a `.php` save.
// ---------------------------------------------------------------------------

/// Panics when the boot could not watch every directory it needs. The boot then
/// emitted `dev.reload.unavailable`, which also covers a watcher that placed
/// some marks before a spent mark limit stopped it, so a reload leg that carried
/// on would grade a project that was not fully watched. The panic names the leg,
/// the errno and filesystem from that event, and the remedy for that errno, in
/// the same shape as `php_host::require_host_php`. Callers wait for `ready`
/// first, so the event is already on the stream.
#[cfg(any(feature = "python", feature = "php"))]
fn require_live_reload(dev: &Dev, what: &str) {
    let unavailable = dev.events_named("dev.reload.unavailable");
    let Some(unavailable) = unavailable.first() else {
        return;
    };
    let errno = unavailable["errno"].as_str().unwrap_or("an unnamed errno");
    let filesystem = match unavailable["filesystem"].as_str() {
        None | Some("unknown") => "an unidentified filesystem".to_string(),
        Some(name) => format!("`{name}`"),
    };
    panic!(
        "{what}: the boot could not watch every directory it needs (`dev.reload.unavailable`: \
         {errno} on {filesystem}), so this leg cannot grade a reload. {}",
        reload_remedy(errno, unavailable["cause"].as_str())
    );
}

/// The remedy for one `dev.reload.unavailable`, one clause per errno, and for
/// `EPERM` one per `cause` the event names. The words mirror the sentences in
/// `blastit-events`' `pretty.rs`, which this suite reads from the binary.
#[cfg(any(feature = "python", feature = "php"))]
fn reload_remedy(errno: &str, cause: Option<&str>) -> &'static str {
    match (errno, cause) {
        ("EPERM", Some("seccomp")) => {
            "`fanotify_init` was refused and a seccomp filter is active: allow it \
             (`--security-opt seccomp=unconfined`, as `make rs-test-php-image` runs it), or run \
             the suite on the host or a CI runner."
        }
        ("EPERM", Some("capability")) => {
            "This kernel (< 5.13) needs `CAP_SYS_ADMIN` for the file-handle group: `--cap-add \
             SYS_ADMIN`, or run the suite on the host or a CI runner."
        }
        ("EPERM", _) => {
            "`fanotify_init` was refused and no cause is visible from here: run the suite on the \
             host or a CI runner."
        }
        ("ENOSYS" | "EINVAL", _) => {
            "This kernel is too old for the file-handle watch group: run the suite on a newer \
             kernel, or on the host or a CI runner."
        }
        ("EOPNOTSUPP", _) => {
            "The filesystem has no file handles: set `TMPDIR` to a path on a bind-mounted host \
             or tmpfs/ext4 volume, then rerun."
        }
        ("ENOSPC", _) => {
            "The fanotify mark limit is spent: raise `fs.fanotify.max_user_marks`, then rerun."
        }
        ("EMFILE", _) => "The process is out of file descriptors: raise `ulimit -n`, then rerun.",
        _ => "Run the suite on the host or a CI runner that can watch for saves.",
    }
}

/// The first transcript line containing `needle`, or a bounded failure that
/// prints the whole transcript.
#[cfg(all(
    feature = "python",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
fn wait_for_line(dev: &Dev, needle: &str) -> String {
    let deadline = Instant::now() + BOOT_TIMEOUT;
    loop {
        let text = dev.text();
        if let Some(line) = text.lines().find(|line| line.contains(needle)) {
            return line.to_owned();
        }
        assert!(
            Instant::now() < deadline,
            "no line containing `{needle}`:\n{text}"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// The filter a boot runs under in the seccomp tests: `fanotify_init` answers
/// `errno`, every other call is allowed, and a foreign syscall architecture is
/// killed rather than waved through.
#[cfg(all(
    feature = "python",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
fn deny_fanotify_init(errno: i32) -> Vec<libc::sock_filter> {
    // `struct seccomp_data`: `nr` at offset 0, `arch` at offset 4.
    const NR_AT: u32 = 0;
    const ARCH_AT: u32 = 4;
    const AUDIT_ARCH: u32 = if cfg!(target_arch = "x86_64") {
        0xc000_003e // AUDIT_ARCH_X86_64
    } else {
        0xc000_00b7 // AUDIT_ARCH_AARCH64
    };
    const LOAD_WORD: u16 = (libc::BPF_LD | libc::BPF_W | libc::BPF_ABS) as u16;
    const JUMP_IF_EQUAL: u16 = (libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K) as u16;
    const RETURN: u16 = (libc::BPF_RET | libc::BPF_K) as u16;
    const KILL_PROCESS: u32 = 0x8000_0000;
    const ALLOW: u32 = 0x7fff_0000;
    const ERRNO: u32 = 0x0005_0000;
    let statement = |code: u16, k: u32| libc::sock_filter {
        code,
        jt: 0,
        jf: 0,
        k,
    };
    let branch = |k: u32, jt: u8, jf: u8| libc::sock_filter {
        code: JUMP_IF_EQUAL,
        jt,
        jf,
        k,
    };
    vec![
        statement(LOAD_WORD, ARCH_AT),
        branch(AUDIT_ARCH, 1, 0), // our architecture: skip the kill; any other: kill
        statement(RETURN, KILL_PROCESS),
        statement(LOAD_WORD, NR_AT),
        branch(libc::SYS_fanotify_init as u32, 0, 1), // fanotify_init: errno; else: allow
        statement(RETURN, ERRNO | errno as u32),
        statement(RETURN, ALLOW),
    ]
}

/// Runs `command` under the filter that answers `fanotify_init` with `deny`'s
/// errno, when `deny` is `Some`.
#[cfg(all(
    feature = "python",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
fn confine(command: &mut Command, deny: Option<i32>) {
    use std::os::unix::process::CommandExt;

    let Some(errno) = deny else { return };
    let program = deny_fanotify_init(errno);
    // SAFETY: the closure runs in the forked child before `exec`. It makes two
    // raw syscalls on memory it already owns, allocates nothing and takes no
    // lock, which is what a `pre_exec` hook must do.
    unsafe { command.pre_exec(move || install_filter(&program)) };
}

/// Builds that cannot install the filter never ask for one.
#[cfg(not(all(
    feature = "python",
    any(target_arch = "x86_64", target_arch = "aarch64")
)))]
fn confine(_command: &mut Command, deny: Option<i32>) {
    assert!(deny.is_none(), "this build cannot install a seccomp filter");
}

/// Sets `no_new_privs` and installs `program` in the calling process. Only
/// `prctl` and `seccomp(2)` run here, over memory the child already holds, so
/// it is sound between `fork` and `exec`.
#[cfg(all(
    feature = "python",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
fn install_filter(program: &[libc::sock_filter]) -> std::io::Result<()> {
    let len = u16::try_from(program.len())
        .map_err(|_| std::io::Error::other("the seccomp program is longer than u16::MAX"))?;
    let fprog = libc::sock_fprog {
        len,
        filter: program.as_ptr().cast_mut(),
    };
    // SAFETY: `prctl` takes integers only and reads no memory from this process.
    if unsafe {
        libc::prctl(
            libc::PR_SET_NO_NEW_PRIVS,
            1 as libc::c_ulong,
            0 as libc::c_ulong,
            0 as libc::c_ulong,
            0 as libc::c_ulong,
        )
    } != 0
    {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: the kernel copies the program out during the call, and `fprog`
    // and the slice it points at both outlive it.
    let installed = unsafe {
        libc::syscall(
            libc::SYS_seccomp,
            libc::SECCOMP_SET_MODE_FILTER as libc::c_long,
            0 as libc::c_long,
            std::ptr::addr_of!(fprog),
        )
    };
    if installed != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// `blastit dev` under a real seccomp filter that refuses `fanotify_init` with
/// `EPERM`, the shape a container profile gives. The boot names the `seccomp`
/// cause and its remedy in the one human sentence, which blames no filesystem;
/// it emits exactly one `dev.reload.unavailable` that carries the cause; and it
/// serves `200` throughout.
#[cfg(all(
    feature = "python",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn seccomp_denied_fanotify_init_names_the_seccomp_cause_and_keeps_serving() {
    let project = Project::new("seccomp-watch");
    project.write("Blastfile", RELOAD_MANIFEST);
    project.write("app.py", RELOAD_APP);
    project.write("models.py", "VERSION = 1\n");

    // The human sentence, in the default format.
    {
        let mut dev = Dev::start_denying_fanotify_init(&project, &[], libc::EPERM);
        let dev = StopOnDrop(&mut dev);
        dev.0.wait_ready("/");
        let line = wait_for_line(dev.0, "reload disabled");
        eprintln!("{line}");
        let cause_clause = line.split("(EPERM").next().unwrap_or_default();
        assert!(
            cause_clause.contains("seccomp") && cause_clause.contains("seccomp=unconfined"),
            "the sentence names the seccomp cause and its remedy: {line}"
        );
        assert!(
            line.contains("(EPERM on ") && !cause_clause.contains("overlayfs"),
            "the sentence blames no filesystem for the refusal: {line}"
        );
        assert_eq!(
            dev.0.get("/").status,
            200,
            "the app serves without live reload:\n{}",
            dev.0.text()
        );
    }

    // The machine form: one event, with the errno and the cause.
    {
        let mut dev = Dev::start_denying_fanotify_init(
            &project,
            &[("BLASTIT_LOG_FORMAT", "json")],
            libc::EPERM,
        );
        let dev = StopOnDrop(&mut dev);
        dev.0.wait_ready("/");
        dev.0.wait_event("ready");
        let unavailable = dev.0.events_named("dev.reload.unavailable");
        assert_eq!(
            unavailable.len(),
            1,
            "exactly one `dev.reload.unavailable`:\n{}",
            dev.0.text()
        );
        assert_eq!(unavailable[0]["errno"], "EPERM");
        assert_eq!(unavailable[0]["cause"], "seccomp");
        assert_eq!(
            dev.0.get("/").status,
            200,
            "the app serves without live reload:\n{}",
            dev.0.text()
        );
    }
}

/// The same ladder with `fanotify_init` answering `ENOSYS`, the shape of a kernel
/// built without fanotify. `ENOSYS` is not an `EPERM`, so no cause is read and
/// none is named: the event carries the errno alone, the sentence names no seccomp
/// or capability remedy, and the app serves `200` throughout.
#[cfg(all(
    feature = "python",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn enosys_fanotify_init_names_the_kernel_with_no_cause_and_keeps_serving() {
    let project = Project::new("enosys-watch");
    project.write("Blastfile", RELOAD_MANIFEST);
    project.write("app.py", RELOAD_APP);
    project.write("models.py", "VERSION = 1\n");

    // The human sentence, in the default format.
    {
        let mut dev = Dev::start_denying_fanotify_init(&project, &[], libc::ENOSYS);
        let dev = StopOnDrop(&mut dev);
        dev.0.wait_ready("/");
        let line = wait_for_line(dev.0, "reload disabled");
        eprintln!("{line}");
        assert!(
            line.contains("(ENOSYS on ") && line.contains("fanotify is not available here"),
            "the sentence names the missing kernel feature and its errno: {line}"
        );
        assert!(
            !line.contains("seccomp") && !line.contains("CAP_SYS_ADMIN"),
            "with no cause shown, the sentence names no cause's remedy: {line}"
        );
        assert_eq!(
            dev.0.get("/").status,
            200,
            "the app serves without live reload:\n{}",
            dev.0.text()
        );
    }

    // The machine form: one event, the errno, and no `cause` member at all.
    {
        let mut dev = Dev::start_denying_fanotify_init(
            &project,
            &[("BLASTIT_LOG_FORMAT", "json")],
            libc::ENOSYS,
        );
        let dev = StopOnDrop(&mut dev);
        dev.0.wait_ready("/");
        dev.0.wait_event("ready");
        let unavailable = dev.0.events_named("dev.reload.unavailable");
        assert_eq!(
            unavailable.len(),
            1,
            "exactly one `dev.reload.unavailable`:\n{}",
            dev.0.text()
        );
        assert_eq!(unavailable[0]["errno"], "ENOSYS");
        assert!(
            unavailable[0].get("cause").is_none(),
            "ENOSYS explains no EPERM cause, so the event omits `cause`: {}",
            unavailable[0]
        );
        assert_eq!(
            dev.0.get("/").status,
            200,
            "the app serves without live reload:\n{}",
            dev.0.text()
        );
    }
}

/// A denying boot that loses its port to another process is relaunched on a
/// fresh one, and the relaunch runs under the same filter: the machine form still
/// carries the filter's `EPERM` and its `seccomp` cause. A relaunch that dropped
/// the filter would see the host's real `fanotify_init` and stop testing a
/// refusal at all. The first port is a real loopback listener this test owns, so
/// the first boot's `EADDRINUSE` is its own bind failing against it.
#[cfg(all(
    feature = "python",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn a_denying_boot_that_loses_its_port_is_relaunched_under_the_same_filter() {
    let project = Project::new("seccomp-port-race");
    project.write("Blastfile", RELOAD_MANIFEST);
    project.write("app.py", RELOAD_APP);
    project.write("models.py", "VERSION = 1\n");

    let (held_port, held) = hold_free_port();
    // The held listener keeps the port busy for the whole test, and every
    // connection it accepts is dropped at once: a probe of the held port reads
    // EOF straight away instead of waiting out the request timeout.
    std::thread::spawn(move || {
        for stream in held.incoming() {
            drop(stream);
        }
    });
    let mut dev = Dev::start_denying_fanotify_init_on(
        &project,
        &[("BLASTIT_LOG_FORMAT", "json")],
        libc::EPERM,
        held_port,
    );
    let dev = StopOnDrop(&mut dev);
    dev.0.wait_ready("/");
    dev.0.wait_event("ready");
    assert_ne!(
        dev.0.port,
        held_port,
        "the boot was relaunched on a fresh port:\n{}",
        dev.0.text()
    );
    let unavailable = dev.0.events_named("dev.reload.unavailable");
    assert_eq!(
        unavailable.len(),
        1,
        "the relaunch runs under the filter, so it emits one `dev.reload.unavailable`:\n{}",
        dev.0.text()
    );
    assert_eq!(unavailable[0]["errno"], "EPERM");
    assert_eq!(unavailable[0]["cause"], "seccomp");
}

/// The reload project's manifest plus one route, `third`, that the reload adds.
#[cfg(feature = "python")]
const RELOAD_WITH_THIRD_ROUTE: &str = "\
app \"app\"
entrypoint python \"app:app\" {
    preload \"models\"
}

view app regex '.*' {}

view other GET \"/other/*\" {}

view third GET \"/third/*\" {}
";

/// The `--dev-root` of the boot at `pid`, from its command line: stage 1's after
/// the `execve`, and the replacement image's after a reload.
#[cfg(feature = "python")]
fn dev_root_of(pid: u32) -> PathBuf {
    let bytes = std::fs::read(format!("/proc/{pid}/cmdline")).expect("the boot's command line");
    bytes
        .split(|byte| *byte == 0)
        .filter_map(|arg| std::str::from_utf8(arg).ok())
        .find_map(|arg| arg.strip_prefix("--dev-root="))
        .map(PathBuf::from)
        .unwrap_or_else(|| panic!("no --dev-root in the command line of pid {pid}"))
}

/// Checks that the root, `views/` and `views/<n>` for each of the first `slots`
/// routes are all directories, owned by the caller, `0700`. Each entry is read
/// with `symlink_metadata`, so a symlink at a name is a failure, not a followed
/// directory. Prints the listing, so a run shows the modes it found.
#[cfg(feature = "python")]
fn assert_private_view_tree(root: &Path, slots: usize) {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let uid = rustix::process::geteuid().as_raw();
    let views = root.join("views");
    let mut paths = vec![root.to_path_buf(), views.clone()];
    paths.extend((0..slots).map(|index| views.join(index.to_string())));
    let mut listing = String::new();
    let mut bad = Vec::new();
    for path in &paths {
        let line = match std::fs::symlink_metadata(path) {
            Ok(meta) => {
                let mode = meta.permissions().mode() & 0o777;
                if !(meta.is_dir() && meta.uid() == uid && mode == 0o700) {
                    bad.push(path.display().to_string());
                }
                format!(
                    "{mode:04o} uid={} dir={} {}",
                    meta.uid(),
                    meta.is_dir(),
                    path.display()
                )
            }
            Err(err) => {
                bad.push(path.display().to_string());
                format!("missing ({err}) {}", path.display())
            }
        };
        listing.push_str(&line);
        listing.push('\n');
    }
    eprintln!("{listing}");
    assert!(
        bad.is_empty(),
        "not every directory of the view tree is a private 0700 directory owned by the caller \
         ({bad:?}):\n{listing}"
    );
}

/// `R20`: a reload that adds a route creates that route's private directory, and
/// stage 1 leaves every directory of the tree `0700` and owned by the caller,
/// whatever umask the boot runs under.
#[cfg(feature = "python")]
#[test]
fn a_reload_that_adds_a_route_leaves_every_view_directory_private_under_any_umask() {
    for umask in [0o002, 0o077] {
        let project = Project::new(&format!("views-umask-{umask:03o}"));
        project.write("Blastfile", RELOAD_MANIFEST);
        project.write("app.py", RELOAD_APP);
        project.write("models.py", "VERSION = 1\n");
        let runtime = project.path("run");
        blastit_testkit::fs::create_private_dirs(&runtime).expect("a private runtime base");
        let runtime_text = runtime.to_str().expect("a UTF-8 runtime base");
        let mut dev = Dev::start_under_umask(
            &project,
            &[
                ("BLASTIT_LOG_FORMAT", "json"),
                ("XDG_RUNTIME_DIR", runtime_text),
            ],
            umask,
        );
        let dev = StopOnDrop(&mut dev);
        dev.0.wait_ready("/");
        dev.0.wait_event("ready");
        require_live_reload(dev.0, "a reload that adds a route");
        let root = dev_root_of(dev.0.child.id());
        assert_private_view_tree(&root, 2);

        std::fs::write(project.path("Blastfile"), RELOAD_WITH_THIRD_ROUTE)
            .expect("the manifest with a third route");
        std::fs::write(project.path("models.py"), "VERSION = 2\n").expect("the fixed module");
        dev.0.wait_event_mentioning("dev.reload", "models.py");
        // The replacement image serves only after it has made the new route's
        // directory, so a `reload:2` body is the proof that the tree is final.
        let deadline = Instant::now() + BOOT_TIMEOUT;
        loop {
            if dev
                .0
                .try_request("GET", "/")
                .is_some_and(|response| response.body.contains("reload:2"))
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the replacement image never served the new module:\n{}",
                dev.0.text()
            );
            std::thread::sleep(Duration::from_millis(25));
        }
        assert_private_view_tree(&root, 3);
    }
}

/// `R20`: a view directory that already exists is verified, never chmodded
/// through. A symlink planted at the new route's slot is refused by stage 1, and
/// the directory it points at keeps its mode.
#[cfg(feature = "python")]
#[test]
fn a_planted_view_directory_is_refused_and_never_chmodded_through() {
    let project = Project::new("views-planted");
    project.write("Blastfile", RELOAD_MANIFEST);
    project.write("app.py", RELOAD_APP);
    project.write("models.py", "VERSION = 1\n");
    let runtime = project.path("run");
    blastit_testkit::fs::create_private_dirs(&runtime).expect("a private runtime base");
    let runtime_text = runtime.to_str().expect("a UTF-8 runtime base");
    let outside = project.path("outside");
    blastit_testkit::fs::create_dirs(&outside).expect("a directory outside the runtime root");
    // `create_dirs` is `0755` minus this test process's umask, so pin the mode
    // explicitly: under a `077` umask it would read `0700` before the boot runs.
    std::fs::set_permissions(
        &outside,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .expect("a 0755 directory outside the runtime root");
    let mut dev = Dev::start_under_umask(
        &project,
        &[
            ("BLASTIT_LOG_FORMAT", "json"),
            ("XDG_RUNTIME_DIR", runtime_text),
        ],
        0o002,
    );
    let dev = StopOnDrop(&mut dev);
    dev.0.wait_ready("/");
    dev.0.wait_event("ready");
    require_live_reload(dev.0, "a planted view directory");
    let root = dev_root_of(dev.0.child.id());
    std::os::unix::fs::symlink(&outside, root.join("views").join("2"))
        .expect("the planted link at the new route's slot");

    std::fs::write(project.path("Blastfile"), RELOAD_WITH_THIRD_ROUTE)
        .expect("the manifest with a third route");
    std::fs::write(project.path("models.py"), "VERSION = 2\n").expect("the fixed module");
    // Either stage 1 refuses and the boot exits, or it serves the new module.
    let deadline = Instant::now() + BOOT_TIMEOUT;
    let refused = loop {
        if dev.0.child.try_wait().expect("the boot's state").is_some() {
            break true;
        }
        if dev
            .0
            .try_request("GET", "/")
            .is_some_and(|response| response.body.contains("reload:2"))
        {
            break false;
        }
        assert!(
            Instant::now() < deadline,
            "the boot neither refused nor served the reload:\n{}",
            dev.0.text()
        );
        std::thread::sleep(Duration::from_millis(25));
    };
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let mode = std::fs::metadata(&outside)
        .expect("the directory outside the runtime root")
        .permissions()
        .mode()
        & 0o777;
    eprintln!(
        "outside {mode:04o} uid={}",
        std::fs::metadata(&outside).map_or(0, |m| m.uid())
    );
    assert_eq!(
        mode,
        0o755,
        "stage 1 chmodded the directory a planted view link points at:\n{}",
        dev.0.text()
    );
    assert!(
        refused,
        "stage 1 served a reload whose view directory is a planted symlink:\n{}",
        dev.0.text()
    );
    assert!(
        dev.0.text().contains("view directory:"),
        "the refusal names the view directory:\n{}",
        dev.0.text()
    );
}

/// Polls `GET /` until it answers the refusal page (`500`) with `needle` in its body, for at
/// most [`BOOT_TIMEOUT`]. The state a refused save sets reaches the scheduler a moment after
/// its warning is printed (#643).
#[cfg(feature = "python")]
fn await_refusal_page(dev: &Dev, needle: &str) -> String {
    let deadline = Instant::now() + BOOT_TIMEOUT;
    loop {
        if let Some(reply) = dev.try_request("GET", "/")
            && reply.status == 500
            && reply.body.contains(needle)
        {
            return reply.body;
        }
        assert!(
            Instant::now() < deadline,
            "GET / never answered the refusal page naming `{needle}`:\n{}",
            dev.text()
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// §4: a `Blastfile` or preloaded module that does not parse prints the interpreter's own
/// sentence, and every request answers the error page that repeats it until a valid save,
/// which reloads once and is served (#643).
#[cfg(feature = "python")]
#[test]
fn a_broken_save_answers_the_error_page_and_a_good_one_reloads() {
    let project = Project::new("reload");
    project.write("Blastfile", RELOAD_MANIFEST);
    project.write("app.py", RELOAD_APP);
    project.write("models.py", "VERSION = 1\n");
    let mut dev = Dev::start_with(&project, &[("BLASTIT_LOG_FORMAT", "json")], &[]);
    let dev = StopOnDrop(&mut dev);
    dev.0.wait_ready("/");
    dev.0.wait_event("ready");
    require_live_reload(dev.0, "live reload of a broken save");
    assert!(
        dev.0.get("/").body.contains("reload:1"),
        "the boot serves the preloaded module:\n{}",
        dev.0.text()
    );

    // A half-written module: the parent compiles it (never imports it), warns
    // with the file's own sentence, and retires nothing.
    std::fs::write(project.path("models.py"), "VERSION = (\n").expect("the broken module");
    let warning = dev.0.wait_event_mentioning("manifest.warning", "models.py");
    let message = warning["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("SyntaxError") && message.contains("models.py"),
        "the interpreter's own preflight sentence names the file and the error: {message}"
    );
    assert!(
        dev.0.events_named("dev.reload").is_empty(),
        "a broken module reloads nothing:\n{}",
        dev.0.text()
    );
    let page = await_refusal_page(dev.0, "models.py");
    assert!(
        page.contains("SyntaxError"),
        "the error page carries the refusal's sentence:\n{page}"
    );

    // A `Blastfile` that does not parse: one warning naming the file and its
    // position, and the error page names it too.
    std::fs::write(
        project.path("Blastfile"),
        "app \"app\"\nentrypoint python \"app:app\"\n\nview app regex '.*' {\n",
    )
    .expect("the invalid manifest");
    let warning = dev.0.wait_event_mentioning("manifest.warning", "Blastfile");
    let message = warning["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("Blastfile") && message.contains(':'),
        "one sentence naming the file and its position: {message}"
    );
    assert!(
        dev.0.events_named("dev.reload").is_empty(),
        "an invalid manifest must not reload anything"
    );
    await_refusal_page(dev.0, "Blastfile");

    std::fs::write(project.path("Blastfile"), RELOAD_MANIFEST).expect("the valid manifest");
    std::fs::write(project.path("models.py"), "VERSION = 2\n").expect("the fixed module");
    let reload = dev.0.wait_event_mentioning("dev.reload", "models.py");
    let routes: Vec<&str> = reload["routes"]
        .as_array()
        .expect("a routes list")
        .iter()
        .filter_map(|route| route.as_str())
        .collect();
    assert_eq!(
        routes,
        ["app", "other"],
        "the reload names every view, never a subset: {reload}"
    );
    assert_eq!(reload["reason"], "blastfile", "{reload}");
    let files: Vec<&str> = reload["files"]
        .as_array()
        .expect("a files list")
        .iter()
        .filter_map(|file| file.as_str())
        .collect();
    assert!(
        !files.is_empty() && files.iter().all(|file| file.starts_with('/')),
        "every changed path is absolute: {files:?}"
    );
    // The cycle stops the scheduler and re-execs the image, so a request during
    // it may be accepted and not answered: poll with `try_request`.
    let deadline = Instant::now() + BOOT_TIMEOUT;
    loop {
        if dev
            .0
            .try_request("GET", "/")
            .is_some_and(|response| response.body.contains("reload:2"))
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the replacement image never served the new module:\n{}",
            dev.0.text()
        );
        std::thread::sleep(Duration::from_millis(25));
    }

    // A module save alone is the `loaded` reason, and one save is one reload.
    std::fs::write(project.path("models.py"), "VERSION = 3\n").expect("the module save");
    let deadline = Instant::now() + BOOT_TIMEOUT;
    while dev.0.events_named("dev.reload").len() < 2 {
        assert!(
            Instant::now() < deadline,
            "the module save never reloaded:\n{}",
            dev.0.text()
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    let reloads = dev.0.events_named("dev.reload");
    assert_eq!(reloads.len(), 2, "one save is exactly one reload");
    assert_eq!(reloads[1]["reason"], "loaded", "{}", reloads[1]);
}

/// Polls `GET /` until its body carries `needle`, through `try_request`: a reload
/// cycle may refuse a request in flight, so one miss is not an answer.
#[cfg(feature = "python")]
fn await_body(dev: &Dev, needle: &str) {
    let deadline = Instant::now() + BOOT_TIMEOUT;
    loop {
        if dev
            .try_request("GET", "/")
            .is_some_and(|response| response.body.contains(needle))
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the boot never served `{needle}`:\n{}",
            dev.text()
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Waits until the boot has reported `count` `dev.reload` events in all.
#[cfg(feature = "python")]
fn await_reloads(dev: &Dev, count: usize) {
    let deadline = Instant::now() + BOOT_TIMEOUT;
    while dev.events_named("dev.reload").len() < count {
        assert!(
            Instant::now() < deadline,
            "the save never reloaded (wanted {count} `dev.reload`):\n{}",
            dev.text()
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Two save shapes editors use that the suite did not cover: a sibling written
/// and renamed over the module (vim, most IDEs), and an in-place truncate whose
/// handle stays open while the new text is written. Each is one `loaded` reload,
/// and the next request serves the new module.
#[cfg(feature = "python")]
#[test]
fn a_python_save_by_rename_or_held_open_truncate_reloads() {
    let project = Project::new("reload-save-shapes");
    project.write("Blastfile", RELOAD_MANIFEST);
    project.write("app.py", RELOAD_APP);
    project.write("models.py", "VERSION = 1\n");
    let mut dev = Dev::start_with(&project, &[("BLASTIT_LOG_FORMAT", "json")], &[]);
    let dev = StopOnDrop(&mut dev);
    dev.0.wait_ready("/");
    dev.0.wait_event("ready");
    require_live_reload(dev.0, "live reload of a rename or a held-open save");
    assert!(
        dev.0.get("/").body.contains("reload:1"),
        "the boot serves the preloaded module:\n{}",
        dev.0.text()
    );

    // Rename: the editor writes a sibling and moves it over the module.
    std::fs::write(project.path("models.py.tmp"), "VERSION = 2\n").expect("the sibling write");
    std::fs::rename(project.path("models.py.tmp"), project.path("models.py"))
        .expect("the rename over the module");
    await_reloads(dev.0, 1);
    await_body(dev.0, "reload:2");
    let reloads = dev.0.events_named("dev.reload");
    assert_eq!(
        reloads.len(),
        1,
        "one rename is exactly one reload:\n{}",
        dev.0.text()
    );
    assert_eq!(reloads[0]["reason"], "loaded", "{}", reloads[0]);

    // Held open: the handle truncates the module, writes the new text and stays
    // open for a while. The change is the close, so the reload waits for it.
    {
        use std::io::Write as _;
        let mut handle = std::fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(project.path("models.py"))
            .expect("the module, opened for an in-place save");
        handle
            .write_all(b"VERSION = 3\n")
            .expect("the in-place write");
        std::thread::sleep(Duration::from_millis(300));
    }
    await_reloads(dev.0, 2);
    await_body(dev.0, "reload:3");
    let reloads = dev.0.events_named("dev.reload");
    assert_eq!(
        reloads.len(),
        2,
        "one held-open save is exactly one reload:\n{}",
        dev.0.text()
    );
    assert_eq!(reloads[1]["reason"], "loaded", "{}", reloads[1]);
}

/// §4: editing a `.php` file the view had already loaded reloads the route and
/// the next request serves the new source.
#[cfg(feature = "php")]
#[test]
fn a_php_save_reloads_and_the_next_request_serves_the_new_source() {
    let host = php_host::require_host_php("PHP live reload");
    let project = Project::new("reload-php");
    project.write(
        "Blastfile",
        "entrypoint php \"public/index.php\"\n\nview app regex '.*' {}\n",
    );
    project.write(
        "public/index.php",
        "<?php require __DIR__ . '/lib.php'; echo \"php-reload:\" . MARKER . \"\\n\";\n",
    );
    project.write("public/lib.php", "<?php const MARKER = 1;\n");
    let mut dev = start_php(&project, &host, &[], &[]);
    let dev = StopOnDrop(&mut dev);
    dev.0.wait_ready("/");
    dev.0.wait_event("ready");
    require_live_reload(dev.0, "live reload of a `.php` save");
    assert!(
        dev.0.get("/").body.contains("php-reload:1"),
        "the boot serves the included file:\n{}",
        dev.0.text()
    );

    std::fs::write(project.path("public/lib.php"), "<?php const MARKER = 2;\n").expect("the save");
    dev.0.wait_event_mentioning("dev.reload", "lib.php");
    let deadline = Instant::now() + BOOT_TIMEOUT;
    loop {
        if dev.0.get("/").body.contains("php-reload:2") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the reloaded route never served the new source:\n{}",
            dev.0.text()
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    println!("reload: a `.php` save reloaded the route and the new source is served");
}

/// The front controller of the two-worker leg. `/hold-<name>` loads
/// `lib-<name>.php`, writes `started-<name>` (the test reads it: the request is
/// in flight on its worker), and blocks until the test writes `release-<name>`.
/// `/<name>` loads the same file and answers at once.
#[cfg(feature = "php")]
const PHP_TWO_WORKER_APP: &str = r#"<?php
$segment = basename((string) ($_SERVER['PATH_INFO'] ?? '/'));
$hold = str_starts_with($segment, 'hold-');
$name = $hold ? substr($segment, 5) : $segment;
if ($name !== 'a' && $name !== 'b') {
    echo "idle\n";
} else {
    require __DIR__ . '/lib-' . $name . '.php';
    if ($hold) {
        $started = fopen(__DIR__ . '/../started-' . $name, 'w');
        fwrite($started, "in-flight\n");
        fclose($started);
        $release = fopen(__DIR__ . '/../release-' . $name, 'r');
        fgets($release);
        fclose($release);
    }
    echo 'marker-' . $name . ':' . constant('MARKER_' . strtoupper($name)) . "\n";
}
"#;

/// Runs `work` on its own thread, and returns the channel its result comes back on.
#[cfg(feature = "php")]
fn background<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> std::sync::mpsc::Receiver<T> {
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(work());
    });
    receiver
}

/// The result of a [`background`] call, waited for at most [`BOOT_TIMEOUT`]. The
/// wait is a channel receive, never a sleep, and a hang is a failure.
#[cfg(feature = "php")]
fn answer<T>(receiver: &std::sync::mpsc::Receiver<T>, what: &str) -> T {
    receiver
        .recv_timeout(BOOT_TIMEOUT)
        .unwrap_or_else(|_| panic!("{what} did not finish within {BOOT_TIMEOUT:?}"))
}

/// Two requests in flight on a route with two workers: each worker loads a file
/// only it loaded, the test saves the first worker's file, and that save must
/// reload the route. Before per-worker report ends, the second worker's spawn
/// closed the first worker's end, so its file was never tracked and the save
/// was dropped (bug #325).
#[cfg(feature = "php")]
#[test]
fn a_save_of_a_file_only_the_first_of_two_workers_loaded_reloads_the_route() {
    let host = php_host::require_host_php("PHP two-worker live reload");
    let project = Project::new("reload-php-workers");
    project.write(
        "Blastfile",
        "entrypoint php \"public/index.php\"\n\nview app regex '.*' {}\n",
    );
    project.write("public/index.php", PHP_TWO_WORKER_APP);
    project.write("public/lib-a.php", "<?php const MARKER_A = 1;\n");
    project.write("public/lib-b.php", "<?php const MARKER_B = 1;\n");
    for fifo in ["started-a", "started-b", "release-a", "release-b"] {
        let made = Command::new("mkfifo")
            .arg(project.path(fifo))
            .status()
            .expect("run mkfifo");
        assert!(made.success(), "mkfifo {fifo}: {made}");
    }
    let mut dev = start_php(&project, &host, &[("BLASTIT_MAX_WORKERS", "2")], &[]);
    let dev = StopOnDrop(&mut dev);
    dev.0.wait_ready("/");
    dev.0.wait_event("ready");
    require_live_reload(dev.0, "live reload of a `.php` save");
    let port = dev.0.port;

    // The first request takes the boot's idle worker; the test does not
    // continue until that worker has the file in hand.
    let held_a = background(move || views::request(port, "GET", "/hold-a"));
    let started_a = background({
        let fifo = project.path("started-a");
        move || std::fs::read_to_string(fifo)
    });
    let started_a =
        answer(&started_a, "/hold-a reaching its worker").expect("read the started-a FIFO");
    assert_eq!(started_a, "in-flight\n", "{}", dev.0.text());

    // The second request finds that worker busy, so the pool forks another.
    let held_b = background(move || views::request(port, "GET", "/hold-b"));
    let started_b = background({
        let fifo = project.path("started-b");
        move || std::fs::read_to_string(fifo)
    });
    let started_b =
        answer(&started_b, "/hold-b reaching a second worker").expect("read the started-b FIFO");
    assert_eq!(started_b, "in-flight\n", "{}", dev.0.text());

    // Release both. Each response is answered, and each worker sends its
    // report after its response and before it is idle again.
    for (name, held) in [("a", &held_a), ("b", &held_b)] {
        let release = background({
            let fifo = project.path(&format!("release-{name}"));
            move || std::fs::write(fifo, "go\n")
        });
        answer(&release, "release the held request").expect("write the release FIFO");
        let response =
            answer(held, &format!("/hold-{name}'s answer")).expect("the held request was answered");
        assert_eq!(response.status, 200, "{}", dev.0.text());
        assert!(
            response.body.contains(&format!("marker-{name}:1")),
            "{}",
            dev.0.text()
        );
    }
    // The scheduler announces a request once its worker is done with it, which
    // is after that worker's report. A save made after both lines are out
    // finds both files reported, whichever worker loaded them.
    dev.0.wait_event_mentioning("request", "/hold-a");
    dev.0.wait_event_mentioning("request", "/hold-b");

    std::fs::write(
        project.path("public/lib-a.php"),
        "<?php const MARKER_A = 2;\n",
    )
    .expect("the save");
    dev.0.wait_event_mentioning("dev.reload", "lib-a.php");
    let deadline = Instant::now() + BOOT_TIMEOUT;
    loop {
        if dev.0.get("/a").body.contains("marker-a:2") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the route never served the first worker's new source:\n{}",
            dev.0.text()
        );
    }
    println!("reload: a save of the first of two workers' files reloaded the route");
}

// ---------------------------------------------------------------------------
// §4: `blastit dev --learn` and loopback safety.
// ---------------------------------------------------------------------------

/// The one-pass project: a routed view with no grant, and an unrouted path that
/// `--learn` has to propose.
#[cfg(feature = "python")]
const LEARN_MANIFEST: &str = "\
# The shop front end: one route, and `--learn` fills in the rest.
app \"app\"
entrypoint python \"app:application\"

postgres $DATABASE_URL

view shop GET \"/shop/*\" {}
";

/// A started `--learn` boot, ready to be exercised.
#[cfg(feature = "python")]
fn learn_dev(project: &Project, url: &str) -> Dev {
    let interpreter = python_for("3.14");
    Dev::start_with(
        project,
        &[
            ("DATABASE_URL", url),
            (
                "BLASTIT_PYTHON",
                interpreter.to_str().expect("a UTF-8 interpreter path"),
            ),
            ("BLASTIT_LOG_FORMAT", "json"),
        ],
        &["--learn"],
    )
}

/// §4: one `--learn` pass records the missing view and the parameterized grant,
/// preserves the author's comment, prints the exact `learn:` line, and never
/// proposes a view for a vulnerability scanner's probe.
#[cfg(feature = "python")]
#[test]
fn a_learn_pass_records_views_and_parameterized_grants_and_ignores_probes() {
    use pg_upstream::PgUpstream;

    let server = PgUpstream::start();
    let url = format!(
        "postgresql://real-user:s3cr3t@127.0.0.1:{}/shop?sslmode=disable",
        server.port()
    );
    let project = Project::new("learn");
    let manifest = project.write("Blastfile", LEARN_MANIFEST);
    project.write("app.py", GRANT_APP);
    let mut dev = learn_dev(&project, &url);
    let dev = StopOnDrop(&mut dev);
    dev.0.wait_ready("/shop/read");

    // A routed request whose statement the file never granted, and an unrouted
    // path `--learn` has to turn into a view.
    assert_eq!(dev.0.json_request("GET", "/shop/read")["ok"], true);
    assert_eq!(dev.0.json_request("GET", "/cart/7")["ok"], true);
    // The scan: a dotfile, a VCS path and a traversal are never proposals.
    for probe in ["/.env", "/.git/config", "/../../etc/passwd"] {
        let _ = dev.0.try_request("GET", probe);
    }
    // The learn tally lives in init, so wait for the request event first.
    dev.0.wait_event_mentioning("request", "/cart/7");

    let status = dev.0.terminate().expect("the learn run exits");
    assert_eq!(
        status.code(),
        Some(0),
        "a clean learn pass exits 0:\n{}",
        dev.0.text()
    );
    let learned = std::fs::read_to_string(&manifest).expect("the learned manifest");
    for expected in [
        "view cart ",
        "\"/cart/{id:int}\"",
        "SELECT id, name FROM products WHERE id = $?",
    ] {
        assert!(
            learned.contains(expected),
            "the learned file is missing `{expected}`:\n{learned}"
        );
    }
    assert!(
        learned.contains("# The shop front end: one route"),
        "the author's comment is preserved:\n{learned}"
    );
    for forbidden in [".env", ".git", "etc/passwd", "= 7", "'7'", "s3cr3t"] {
        assert!(
            !learned.contains(forbidden),
            "`{forbidden}` must never reach the file:\n{learned}"
        );
    }
    // The exact human line, with the absolute path and both counts in their own
    // number (`docs/local.md`).
    let absolute = std::fs::canonicalize(&manifest).expect("the manifest's absolute path");
    let expected = format!("learn: 1 route, 1 query added → {}", absolute.display());
    assert!(
        dev.0.text().contains(&expected),
        "the summary line is `{expected}`:\n{}",
        dev.0.text()
    );
}

/// §4: a statement that inlines a literal is refused instead of written — the app
/// still answers, and neither the manifest nor the log ever carries the literal.
#[cfg(feature = "python")]
#[test]
fn learn_refuses_a_literal_and_never_writes_it() {
    use pg_upstream::PgUpstream;

    let server = PgUpstream::start();
    let url = format!(
        "postgresql://real-user:s3cr3t@127.0.0.1:{}/shop?sslmode=disable",
        server.port()
    );
    let project = Project::new("learn-literal");
    let manifest = project.write(
        "Blastfile",
        "app \"app\"\nentrypoint python \"app:application\"\n\npostgres $DATABASE_URL\n\n\
         view literal GET \"/literal\" {}\n",
    );
    project.write("app.py", GRANT_APP);
    let mut dev = learn_dev(&project, &url);
    let dev = StopOnDrop(&mut dev);
    dev.0.wait_ready("/literal");
    assert_eq!(
        dev.0.json_request("GET", "/literal")["ok"],
        true,
        "the literal statement ran under --learn:\n{}",
        dev.0.text()
    );
    dev.0.wait_event_mentioning("request", "/literal");
    let status = dev.0.terminate().expect("the learn run exits");
    assert_eq!(
        status.code(),
        Some(1),
        "a refused statement is exit 1:\n{}",
        dev.0.text()
    );
    let stderr = dev.0.stderr_text();
    assert!(
        stderr.contains("learn: refused"),
        "the refusal is reported: {stderr}"
    );
    assert!(
        !stderr.contains("alice"),
        "a refused literal never reaches a stream: {stderr}"
    );
    let learned = std::fs::read_to_string(&manifest).expect("the manifest is readable");
    assert!(
        !learned.contains("alice") && !learned.contains("SELECT 'alice'"),
        "a literal-bearing statement is never granted:\n{learned}"
    );
}

/// The app the two `--learn` attribution legs serve: each path runs one fixed
/// statement over the route's own socket, and the unrouted paths run none (or
/// the fallback view's `SELECT 1`), so attribution can be read back per route.
#[cfg(feature = "python")]
const LEARN_ATTRIBUTION_APP: &str = r#"
import json
import os
import socket
import struct


def _read_exact(sock, count):
    body = b""
    while len(body) < count:
        chunk = sock.recv(count - len(body))
        if not chunk:
            raise OSError(0, "the server closed the session")
        body += chunk
    return body


def _until_ready(sock):
    while True:
        tag = _read_exact(sock, 1)
        length = struct.unpack("!I", _read_exact(sock, 4))[0]
        body = _read_exact(sock, length - 4)
        if tag == b"E":
            raise RuntimeError("pg: " + body.decode("utf-8", "replace"))
        if tag == b"Z":
            return


def _session():
    url = os.environ["DATABASE_URL"]
    query = url.split("?", 1)[1] if "?" in url else ""
    params = dict(part.split("=", 1) for part in query.split("&") if "=" in part)
    path = os.path.join(params.get("host", "/proc/self/cwd"),
                        ".s.PGSQL." + params.get("port", "5432"))
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    sock.settimeout(10)
    sock.connect(path)
    startup = struct.pack("!I", 196608)
    for name, value in (("user", "blastit"), ("database", "app")):
        startup += name.encode() + b"\0" + value.encode() + b"\0"
    startup += b"\0"
    sock.sendall(struct.pack("!I", len(startup) + 4) + startup)
    _until_ready(sock)
    return sock


def pg(sql):
    sock = _session()
    try:
        body = sql.encode() + b"\0"
        sock.sendall(b"Q" + struct.pack("!I", len(body) + 4) + body)
        _until_ready(sock)
    finally:
        sock.close()


def application(environ, start_response):
    path = environ.get("PATH_INFO", "/")
    try:
        if path == "/a/1":
            pg("SELECT 111")
        elif path == "/b":
            pg("SELECT 222")
        elif path == "/a/2":
            pg("SELECT 333")
        elif path.startswith("/extra/"):
            pg("SELECT 1")
        payload = {"ok": True, "pid": os.getpid()}
        status = "200 OK"
    except Exception as err:  # noqa: BLE001 - the body is the diagnosis
        payload = {"error": str(err)}
        status = "500 Internal Server Error"
    body = json.dumps(payload).encode()
    start_response(status, [("Content-Type", "application/json"),
                            ("Content-Length", str(len(body)))])
    return [body]
"#;

/// The two routes both attribution legs declare, and nothing else.
#[cfg(feature = "python")]
const LEARN_ATTRIBUTION_MANIFEST: &str = "\
app \"app\"
entrypoint python \"app:application\"

postgres $DATABASE_URL

view a regex '/a/.*' {}

view b \"/b\" {}
";

/// §4/§5: two declared routes run under one `--learn` pass, and every statement
/// is attributed to the route whose own view executed it — route `a` keeps both
/// of its statements after route `b`'s view has spawned, and never receives
/// `b`'s.
#[cfg(feature = "python")]
#[test]
fn learn_attributes_queries_per_route_across_concurrent_live_views() {
    use blastit_manifest::{Grant, Manifest, ProxyName};
    use pg_upstream::PgUpstream;

    let server = PgUpstream::start();
    let url = format!(
        "postgresql://real-user:s3cr3t@127.0.0.1:{}/shop?sslmode=disable",
        server.port()
    );
    let project = Project::new("learn-multi-view");
    let manifest = project.write("Blastfile", LEARN_ATTRIBUTION_MANIFEST);
    project.write("app.py", LEARN_ATTRIBUTION_APP);
    let mut dev = learn_dev(&project, &url);
    let dev = StopOnDrop(&mut dev);
    dev.0.wait_ready("/a/1");

    // Route `a` spawns its view and runs `SELECT 111`.
    let a1 = dev.0.json_request("GET", "/a/1");
    assert_eq!(a1["ok"], true, "{a1}\n{}", dev.0.text());
    let pid_a = a1["pid"].as_i64().expect("route a view pid");
    // Route `b` spawns a second view while `a`'s stays live.
    let b = dev.0.json_request("GET", "/b");
    assert_eq!(b["ok"], true, "{b}\n{}", dev.0.text());
    let pid_b = b["pid"].as_i64().expect("route b view pid");
    assert_ne!(pid_a, pid_b, "each route runs in its own view process");
    for (name, pid) in [("a", pid_a), ("b", pid_b)] {
        assert!(
            std::path::Path::new(&format!("/proc/{pid}")).exists(),
            "route {name}'s view ({pid}) must still be live"
        );
    }
    // Route `a` runs `SELECT 333` on its still-live view: attribution comes from
    // `a`'s per-route listener and never drifts onto `b`.
    let a2 = dev.0.json_request("GET", "/a/2");
    assert_eq!(a2["ok"], true, "{a2}\n{}", dev.0.text());
    assert_eq!(
        a2["pid"].as_i64(),
        Some(pid_a),
        "the warm view of route a served /a/2 while route b was live"
    );
    dev.0.wait_event_mentioning("request", "/a/2");

    let status = dev.0.terminate().expect("the learn run exits");
    assert_eq!(
        status.code(),
        Some(0),
        "stdout:\n{}\nstderr:\n{}",
        dev.0.text(),
        dev.0.stderr_text()
    );

    let learned = std::fs::read_to_string(&manifest).expect("the manifest is readable");
    let (parsed, _) =
        Manifest::parse_blastfile(&learned, 20_000).expect("the learned manifest parses");
    let proxy = ProxyName::new("db");
    let queries = |index: usize| -> Vec<String> {
        parsed
            .effective_grants(index)
            .get(&proxy)
            .and_then(Grant::as_postgresql)
            .unwrap_or_else(|| panic!("route {index} received no postgresql grant:\n{learned}"))
            .queries()
            .to_vec()
    };
    assert_eq!(
        queries(0),
        vec!["SELECT 111", "SELECT 333"],
        "route a keeps both of its statements after route b spawned:\n{learned}"
    );
    assert_eq!(
        queries(1),
        vec!["SELECT 222"],
        "route b never receives route a's statements:\n{learned}"
    );
    assert!(
        dev.0.text().contains("learn: 0 routes, 3 queries added"),
        "the summary counted all three queries:\n{}",
        dev.0.text()
    );
}

/// §4/§5: the first declared route keeps **all** its statements when unrouted
/// requests exist; the fallback view's `SELECT 1` belongs to the inferred view,
/// never to a declared one.
#[cfg(feature = "python")]
#[test]
fn first_declared_route_keeps_all_queries_when_unrouted_requests_exist() {
    use blastit_manifest::{Grant, Manifest, ProxyName};
    use pg_upstream::PgUpstream;

    let server = PgUpstream::start();
    let url = format!(
        "postgresql://real-user:s3cr3t@127.0.0.1:{}/shop?sslmode=disable",
        server.port()
    );
    let project = Project::new("learn-first-route");
    let manifest = project.write("Blastfile", LEARN_ATTRIBUTION_MANIFEST);
    project.write("app.py", LEARN_ATTRIBUTION_APP);
    let mut dev = learn_dev(&project, &url);
    let dev = StopOnDrop(&mut dev);
    dev.0.wait_ready("/a/1");

    // a → 111, unrouted → no SQL, b → 222, a again → 333, unrouted fallback → 1.
    for path in ["/a/1", "/zzz/9", "/b", "/a/2", "/extra/7"] {
        let answer = dev.0.json_request("GET", path);
        assert_eq!(answer["ok"], true, "{path}: {answer}\n{}", dev.0.text());
    }
    for path in ["/zzz/9", "/extra/7", "/a/2"] {
        dev.0.wait_event_mentioning("request", path);
    }

    let status = dev.0.terminate().expect("the learn run exits");
    assert_eq!(
        status.code(),
        Some(0),
        "stdout:\n{}\nstderr:\n{}",
        dev.0.text(),
        dev.0.stderr_text()
    );

    let learned = std::fs::read_to_string(&manifest).expect("the manifest is readable");
    let (parsed, _) =
        Manifest::parse_blastfile(&learned, 20_000).expect("the learned manifest parses");
    let route_names: Vec<&str> = parsed.routes().iter().map(|route| route.name()).collect();
    assert_eq!(
        route_names,
        vec!["a", "b", "extra", "zzz"],
        "only the truly-unrouted requests contribute inferred routes:\n{learned}"
    );
    let proxy = ProxyName::new("db");
    let queries = |index: usize| -> Vec<String> {
        parsed
            .effective_grants(index)
            .get(&proxy)
            .and_then(Grant::as_postgresql)
            .unwrap_or_else(|| panic!("route {index} received no postgresql grant:\n{learned}"))
            .queries()
            .to_vec()
    };
    assert_eq!(
        queries(0),
        vec!["SELECT 111", "SELECT 333"],
        "the first declared route keeps all of its statements, and none of the fallback's:\n{learned}"
    );
    assert_eq!(
        queries(1),
        vec!["SELECT 222"],
        "route b keeps its exact statement:\n{learned}"
    );
    assert!(
        dev.0.text().contains("learn: 2 routes, 3 queries added"),
        "the summary reports two inferred routes and all three routed queries:\n{}",
        dev.0.text()
    );
}

/// §4: loopback by default — a non-loopback `--host` is refused with the variable
/// to set, and with it the boot serves and says it is exposed.
#[cfg(feature = "static")]
#[test]
fn a_non_loopback_host_needs_the_exposure_acknowledgement() {
    let project = Project::new("expose");
    project.write("Blastfile", SPA_MANIFEST);
    project.write("site/index.html", SPA_INDEX);

    let refused = run_dev_with(&project, &[], &["--no-reload", "--host", "0.0.0.0"]);
    refused.refused_with("a non-loopback host must be refused");
    for expected in [
        "`--host 0.0.0.0` exposes `blastit dev` beyond loopback",
        "The simulation has no authentication",
        "Set BLASTIT_DEV_EXPOSE=1 if that is what you want",
    ] {
        assert!(
            refused.stderr.contains(expected),
            "the refusal names `{expected}`:\n{}",
            refused.stderr
        );
    }

    let mut dev = Dev::start_with(
        &project,
        &[("BLASTIT_DEV_EXPOSE", "1")],
        &["--no-reload", "--host", "0.0.0.0"],
    );
    let dev = StopOnDrop(&mut dev);
    dev.0.wait_ready("/");
    let text = dev.0.text();
    let uid = rustix::process::geteuid().as_raw();
    assert!(
        text.contains(&format!("0.0.0.0:{}", dev.0.port))
            && text.contains(&format!("uid {uid} (EXPOSED, no auth)"))
            && text.contains("there is no authentication")
            && text.contains("(BLASTIT_DEV_EXPOSE)"),
        "an exposed boot names the address, the operator's uid and the variable: {text}"
    );
}

// ---------------------------------------------------------------------------
// §2/§4: prefix mounts, a missing root, the banner, `--no-reload`, and
// `check --learn --dry-run`.
// ---------------------------------------------------------------------------

/// §2: a `static` mount serves under its prefix with the prefix stripped, and
/// the longest matching prefix answers (`docs/reference/blastfile.md`).
#[cfg(feature = "static")]
#[test]
fn a_prefix_mount_serves_under_its_prefix_and_the_longest_one_wins() {
    let project = Project::new("mounts");
    project.write("Blastfile", MOUNTS_MANIFEST);
    write_mounts(&project.dir);
    let mut dev = Dev::start(&project, &[("PATH", "/nonexistent")]);
    let dev = StopOnDrop(&mut dev);
    dev.0.wait_ready("/static/app.js");
    let shallow = dev.0.get("/static/app.js");
    assert_200("the prefix mount", &shallow);
    assert!(shallow.body.contains("shallow mount"), "{:?}", shallow.body);
    let deep = dev.0.get("/static/deep/app.js");
    assert_200("the deeper mount", &deep);
    assert!(deep.body.contains("deeper mount"), "{:?}", deep.body);
}

/// §2: a missing static root stops the boot before a listener binds.
#[test]
fn a_missing_static_root_stops_the_boot_before_it_binds() {
    let project = Project::new("missing-root");
    project.write("Blastfile", "static \"/\" {\n    root \"public\"\n}\n");
    let outcome = run_dev(&project, &[]);
    outcome.refused_with("a missing static root must refuse the boot");
    for expected in [
        "Blastfile",
        "mount \"/\" (index 0)",
        "static root \"public\"",
        "no such file or directory",
    ] {
        assert!(
            outcome.stderr.contains(expected),
            "the refusal names `{expected}`:\n{}",
            outcome.stderr
        );
    }
}

/// §4: the banner lists one row per view and per mount (`docs/local.md`).
#[cfg(all(feature = "python", feature = "static"))]
#[test]
fn the_banner_names_every_view_and_mount() {
    let project = Project::new("banner");
    project.write(
        "Blastfile",
        "app \"app\"\nentrypoint python \"app:app\"\n\nstatic \"/site\" {\n    root \"site\"\n}\n\n\
         view hello GET \"/hello/*\" {}\n",
    );
    project.write("app.py", PARALLEL_APP);
    project.write("site/index.html", SPA_INDEX);
    let mut dev = Dev::start(&project, &[]);
    let dev = StopOnDrop(&mut dev);
    dev.0.wait_ready("/site/index.html");
    let text = dev.0.text();
    let row = |kind: &str| {
        text.lines()
            .find(|line| line.split_whitespace().next() == Some(kind))
            .map(|line| {
                line.split_whitespace()
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_else(|| panic!("no `{kind}` row in:\n{text}"))
    };
    // A mount's `fallback` answers `GET`/`HEAD` only: everything else is the
    // documented `405` naming both (`ADR-0007`).
    let refused_method = dev.0.raw("POST", "/hello/x", &[]);
    assert_eq!(refused_method.status, 405, "{}", dev.0.text());
    assert_eq!(
        refused_method.header("allow"),
        Some("GET, HEAD"),
        "the gate names the two methods it answers: {:?}",
        refused_method.head
    );
    assert_eq!(row("view"), ["view", "hello", "GET,", "HEAD", "/hello/.*"]);
    assert_eq!(row("static"), ["static", "/site", "GET,", "HEAD", "site"]);
}

/// Boots `blastfile` with the entry file `entry` (its name and contents) under
/// `runtime`, and asserts the no-method banner row (`common/banner.rs`). The view
/// is `hello` at `/hello/*` with no method list, so it answers every method.
#[cfg(any(feature = "python", feature = "php"))]
fn boot_any_method_banner(runtime: &str, blastfile: &str, entry: (&str, &str)) {
    let project = Project::new(&format!("banner-any-method-{runtime}"));
    project.write("Blastfile", blastfile);
    project.write(entry.0, entry.1);
    // `start_with` is ungated: `start` exists only under python or static.
    let mut dev = Dev::start_with(&project, &[], NO_RELOAD);
    let dev = StopOnDrop(&mut dev);
    dev.0.wait_ready("/hello/x");
    banner::assert_any_method_row(&dev.0.text(), runtime);
}

/// §4: a view with no method list answers every method, and the banner says so in
/// words on Python.
#[cfg(feature = "python")]
#[test]
fn the_banner_says_any_method_for_a_view_with_no_method_on_python() {
    boot_any_method_banner(
        "python",
        "app \"app\"\nentrypoint python \"app:app\"\n\nview hello \"/hello/*\" {}\n",
        ("app.py", PARALLEL_APP),
    );
}

/// §4: the same banner row for the same no-method view on PHP.
#[cfg(feature = "php")]
#[test]
fn the_banner_says_any_method_for_a_view_with_no_method_on_php() {
    boot_any_method_banner(
        "php",
        "app \"app\"\nentrypoint php \"public/index.php\"\n\nview hello \"/hello/*\" {}\n",
        ("public/index.php", "<?php\necho \"hello\\n\";\n"),
    );
}

/// §4: `--no-reload` watches nothing, so a save and a worker-cache write change
/// neither the served body nor the event stream (`docs/reference/cli.md`).
#[cfg(feature = "python")]
#[test]
fn a_no_reload_boot_watches_nothing_and_a_cache_write_never_reloads() {
    let project = Project::new("reload-off");
    project.write("Blastfile", RELOAD_MANIFEST);
    project.write("app.py", RELOAD_APP);
    project.write("models.py", "VERSION = 1\n");
    let mut dev = Dev::start(&project, &[("BLASTIT_LOG_FORMAT", "json")]);
    let dev = StopOnDrop(&mut dev);
    dev.0.wait_ready("/");
    assert!(
        !dev.0.text().contains("\"event\":\"reload\""),
        "`--no-reload` starts no watcher:\n{}",
        dev.0.text()
    );
    std::fs::write(project.path("models.py"), "VERSION = 2\n").expect("the save");
    blastit_testkit::fs::create_dirs(&project.path("__pycache__")).expect("a cache directory");
    std::fs::write(project.path("__pycache__/app.cpython-314.pyc"), b"cache")
        .expect("a cache write");
    std::thread::sleep(Duration::from_millis(1200));
    assert!(
        dev.0.get("/").body.contains("reload:1"),
        "an unwatched save changes nothing:\n{}",
        dev.0.text()
    );
    assert!(dev.0.events_named("dev.reload").is_empty());
}

// ---------------------------------------------------------------------------
// §4/R20: clean shutdown — `SIGTERM` and `SIGINT`, exit `0`, port closed, no
// surviving descendant and the dev root removed.
// ---------------------------------------------------------------------------

/// §4: signalling a serving `blastit dev` reaps its whole tree and removes the
/// runtime root, for both interrupt signals.
///
/// The pid a caller starts **is** init after the in-place `execve`, so the test
/// signals the pid it spawned and looks for survivors by identity
/// (pid + `starttime`), never by a command-line pattern.
#[cfg(feature = "static")]
#[test]
fn sigterm_and_sigint_reap_the_tree_close_the_port_and_remove_the_root() {
    let project = Project::new("shutdown");
    project.write("Blastfile", SPA_MANIFEST);
    write_spa(&project.dir);

    for signal in [libc::SIGTERM, libc::SIGINT] {
        let mut dev = Dev::start(&project, &[]);
        dev.wait_ready("/");
        assert_eq!(dev.get("/sub/page.html").status, 200);
        // The pid of the launch is stage 1 — the whole trap, asserted.
        assert!(
            dev.cmdline().contains("--stage=1"),
            "the launched pid is stage 1: {:?}",
            dev.cmdline()
        );
        let root = dev.dev_root();
        assert!(root.is_dir(), "the run's --dev-root exists while it serves");
        let descendants = dev.descendants();
        assert!(
            !descendants.is_empty(),
            "init forked its components:\n{}",
            dev.text()
        );
        let port = dev.port;

        dev.signal(signal);
        let within = STOP_TIMEOUT + STOP_SLACK;
        let status = child::wait_exit(&mut dev.child, within).unwrap_or_else(|| {
            panic!(
                "blastit dev did not exit within {STOP_TIMEOUT:?} + {STOP_SLACK:?}\n{}",
                dev.text()
            )
        });
        assert_eq!(
            status.code(),
            Some(0),
            "a drained dev boot exits 0, not {status:?}\n{}",
            dev.text()
        );
        // The listener is closed, not merely unused.
        let address = SocketAddr::from(([127, 0, 0, 1], port));
        assert!(
            TcpStream::connect_timeout(&address, Duration::from_millis(200)).is_err(),
            "127.0.0.1:{port} still accepts after the boot exited"
        );
        // No descendant of that tree survived: `starttime` tells a survivor from
        // a recycled pid.
        for (pid, started) in &descendants {
            assert_ne!(
                proc::starttime(*pid),
                Some(*started),
                "pid {pid} of the dev tree survived signal {signal}\n{}",
                dev.text()
            );
        }
        // The ephemeral root is gone (`R20`).
        assert!(
            !root.exists(),
            "the --dev-root survived the exit: {root:?}\n{}",
            dev.text()
        );
        dev.drain_readers();
        dev.serial = None;
    }
}

// ---------------------------------------------------------------------------
// §6: `body raw` without `unvalidated` is refused on the production path, and
// `dev` serves it with the loud warning.
// ---------------------------------------------------------------------------

/// §10.2's production sentence, verbatim.
#[cfg(feature = "python")]
const RAW_REFUSAL: &str = "view \"upload\": body raw hands the request body to the application \
                            unvalidated, and the production path refuses it without the \
                            acknowledgement; write `body raw unvalidated` in that view, or \
                            declare the codec it takes (json, form, none)";

/// §13.2's `RawIngress` warning, verbatim.
#[cfg(feature = "python")]
const RAW_WARNING: &str = "view \"upload\": body raw passes the request body through unvalidated";

/// The app the serving twin posts to: it answers with the request body exactly as
/// it received it, so "byte-for-byte intact" is measured rather than inferred.
#[cfg(feature = "python")]
const RAW_APP: &str = r#"
def app(environ, start_response):
    length = int(environ.get("CONTENT_LENGTH") or 0)
    body = environ["wsgi.input"].read(length) if length else b""
    start_response(
        "200 OK",
        [("Content-Type", "application/octet-stream"),
         ("Content-Length", str(len(body)))],
    )
    return [body]
"#;

/// A manifest whose only view takes a `raw` body, with the acknowledgement as the
/// caller wrote it (` unvalidated` or nothing at all).
#[cfg(feature = "python")]
fn raw_manifest(acknowledgement: &str) -> String {
    format!(
        "app \"app\"\nentrypoint python \"app:app\"\n\nview upload POST \"/upload\" {{\n    \
         body raw{acknowledgement}\n}}\n"
    )
}

/// §6: production stage 1 (the process that binds and forks) refuses a `body raw`
/// route with no acknowledgement — in both log formats, naming the view and the
/// node, and never announcing `ready`.
///
/// An unprivileged `cargo test` never reaches a stage-0 gate, so
/// `--stage=1 --config-fd` (no `--dev-root`) is the strongest reachable form of
/// the production path: it re-reads the manifest from disk.
#[cfg(feature = "python")]
#[test]
fn a_raw_route_without_the_acknowledgement_is_refused_on_the_production_path() {
    use std::os::fd::AsRawFd;

    let document = |dir: &Path, port: u16, format: blastit::config::LogFormat| {
        let config = blastit::config::Config {
            manifest: dir.join("Blastfile"),
            manifest_dir: dir.to_path_buf(),
            port,
            server_port: port,
            log_format: format,
            ..blastit::config::Config::default()
        };
        serde_json::to_vec(&config.to_json()).expect("the configuration document")
    };

    for (format, tag) in [
        (blastit::config::LogFormat::Json, "json"),
        (blastit::config::LogFormat::Pretty, "pretty"),
    ] {
        let _serial = boot_lock();
        let dir = Project::new(&format!("raw-{tag}"));
        dir.write("Blastfile", raw_manifest(""));
        // Each attempt writes its own document, so the port it names is the one
        // it binds; a run that lost that port to another process is retried.
        let (status, stdout, stderr) = boot_on_free_port(
            |port| {
                let path = dir.path("stage1-config.json");
                std::fs::write(&path, document(&dir.dir, port, format)).expect("the document");
                let file = std::fs::File::open(&path).expect("the document file");
                rustix::io::fcntl_setfd(&file, rustix::io::FdFlags::empty())
                    .expect("clear FD_CLOEXEC");
                let fd = file.as_raw_fd();
                let boot = BootCommand::new(BINARY)
                    .args(&["--stage=1", &format!("--config-fd={fd}")])
                    .inherit(&["LD_LIBRARY_PATH", "PYTHONHOME"])
                    .env("BLASTIT_MEM_HIGH_WATERMARK", "100");
                // Killed and reaped at the bound, then the run panics naming both streams.
                let collected = boot.run(wait::PATIENCE);
                let Some(status) = collected.status else {
                    panic!(
                        "the child did not exit within {:?}\n--- stdout\n{}\n--- stderr\n{}",
                        wait::PATIENCE,
                        String::from_utf8_lossy(&collected.stdout),
                        String::from_utf8_lossy(&collected.stderr)
                    )
                };
                (
                    status,
                    String::from_utf8_lossy(&collected.stdout).into_owned(),
                    String::from_utf8_lossy(&collected.stderr).into_owned(),
                )
            },
            |(_, stdout, stderr): &(ExitStatus, String, String)| {
                lost_the_port(stdout) || lost_the_port(stderr)
            },
        );
        // A refusal reaches the emitter's descriptor as one sentence: JSON wraps
        // it in an `app.output` event (with the quotes escaped), pretty writes it
        // as plain text. Both are read back, never grepped in the encoded line.
        let events: Vec<String> = stdout
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|event| event["event"] == "app.output")
            .filter_map(|event| event["line"].as_str().map(ToOwned::to_owned))
            .collect();
        let refusal = format!("{stdout}\n{}", events.join("\n"));
        assert_eq!(
            status.code(),
            Some(1),
            "a refused boot exits 1\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
        assert!(
            refusal.contains(RAW_REFUSAL),
            "the refusal is §10.2's sentence: {refusal}"
        );
        assert!(
            refusal.contains("view \"upload\"") && refusal.contains("body raw unvalidated"),
            "the refusal names the view and the node that fixes it: {refusal}"
        );
        assert!(
            stderr.is_empty(),
            "stage 1 writes the refusal on the emitter's descriptor, not fd 2: {stderr}"
        );
        assert!(
            !refusal.lines().any(|line| line
                .split_whitespace()
                .any(|word| word == "\"event\":\"ready\"")),
            "a refused boot never announces `ready`: {stdout}"
        );
    }
}

/// §6/§4: `dev` is the environment that serves the same file — with the loud
/// warning — and the body reaches the application byte for byte.
#[cfg(feature = "python")]
#[test]
fn dev_serves_a_raw_route_byte_for_byte_and_still_warns() {
    // A payload every other codec would refuse: a duplicate key and trailing
    // bytes.
    const PAYLOAD: &str = "{\"a\":1,\"a\":2} trailing";
    for acknowledgement in ["", " unvalidated"] {
        let project = Project::new("raw-dev");
        project.write("Blastfile", raw_manifest(acknowledgement));
        project.write("app.py", RAW_APP);
        let mut dev = Dev::start(&project, &[]);
        let dev = StopOnDrop(&mut dev);
        dev.0.wait_ready("/upload");
        let response = views::request_with(
            dev.0.port,
            "POST",
            "/upload",
            &[("Content-Type", "application/octet-stream")],
            Some(PAYLOAD),
        )
        .unwrap_or_else(|| panic!("no answer to the raw post:\n{}", dev.0.text()));
        assert_200("the raw post", &response);
        assert_eq!(
            response.body, PAYLOAD,
            "the raw body reaches the application and the client unchanged"
        );
        assert!(
            dev.0.text().contains(RAW_WARNING),
            "dev keeps the loud warning (`{acknowledgement:?}`):\n{}",
            dev.0.text()
        );
        assert!(
            !dev.0.text().contains("production path refuses"),
            "the boot refusal never fires in dev:\n{}",
            dev.0.text()
        );
    }
}

/// The burning view's manifest: every path is the view, served by the
/// `application` callable of `app.py`.
#[cfg(feature = "python")]
const BURNING_MANIFEST: &str = "\
app \"app\"
entrypoint python \"app:application\"

view app regex '.*' {}
";

/// #378, ADR-0018 point 7: `blastit dev` only **warns** about a view whose CPU with
/// no request open passed its cap, because Vite's own watcher is expected to spend
/// it. The production half of the same story, a recycle, is the root leg
/// `a_production_view_that_burns_cpu_with_no_request_is_recycled` in
/// `e2e_prod_refusals.rs` (`make e2e-root`).
#[cfg(feature = "python")]
#[test]
fn a_dev_view_that_burns_cpu_with_no_request_is_warned_and_kept() {
    let project = Project::new("unowned-warn");
    project.write("Blastfile", BURNING_MANIFEST);
    project.write("app.py", burn::BURNING_APP);
    let mut dev = Dev::start(
        &project,
        &[
            ("BLASTIT_LOG_FORMAT", "json"),
            ("BLASTIT_FQ_MAX_DEBT", "50ms"),
            ("BLASTIT_FQ_DEBT_TTL", "300ms"),
        ],
    );
    let dev = StopOnDrop(&mut dev);
    dev.0.wait_event("ready");
    assert_eq!(dev.0.get("/burn").status, 200);
    dev.0.wait_event("process.unowned");
    let unowned = dev.0.events_named("process.unowned");
    assert_eq!(unowned[0]["action"], "warned", "{unowned:?}");
    let retired: Vec<_> = dev
        .0
        .events_named("process.retired")
        .into_iter()
        .filter(|event| event["reason"] == "cpu_without_request")
        .collect();
    assert!(retired.is_empty(), "`dev` never recycles: {retired:?}");
}
