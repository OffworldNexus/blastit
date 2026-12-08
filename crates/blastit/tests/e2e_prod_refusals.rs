#![allow(clippy::unwrap_used, clippy::expect_used)]
//! `TESTING_PLAN.md` §6 — **fail-closed startup and runtime integrity**, end to
//! end through the real `blastit` image.
//!
//! One suite for the promise that a deployment which cannot keep its invariants
//! never serves: the caller must hold the isolation capabilities, no ancestor of
//! the tree may be writable by a uid a view runs as, the manifest must be a
//! plain file, an unknown preset is refused by the command line, an environment
//! that cannot be rewritten is refused by name (never by value), an interpreter
//! this build cannot embed is refused with its remedies, and every PHP boot
//! gate — package, `.dynsym`, minor, shim, timeout, inode — refuses before the
//! listener binds.
//!
//! Nothing here inspects a function: each case starts `blastit` and reads what an
//! operator reads, on the stream the capability gate really writes to (stage 0
//! refusals are raw text on fd 2; stage 1 refusals are `app.output` events on
//! fd 1, per `docs/knowledge/LESSONS.md`). A leg that needs uid 0 is `#[ignore]`d
//! (so `cargo test` never runs or skips it), run by `make e2e-root`, and fails
//! naming that command when run as another user; the one refusal only an
//! unprivileged caller can produce fails when run as root. A host without a C
//! compiler or a `libphp` fails that leg, naming the command that installs it.
//!
//! Absorbed and deleted here: `critical_dev_and_fail_closed.rs`,
//! `no_python_build.rs`, the §6 residue of `critical_config_and_presets.rs` and
//! `smoke.rs`, and `critical_raw_ingress.rs`'s tampered-manifest re-read.

/// The host's NTS `libphp` + shim, resolved **without** the code under test, so
/// a discovery regression cannot read as "this host has no PHP".
#[cfg(feature = "php")]
#[path = "common/php_host.rs"]
mod php_host;

/// Holding a boot at its stage-0 → stage-1 `execve` (`ptrace`), for the swap leg.
#[cfg(feature = "php")]
#[path = "common/exec_stop.rs"]
mod exec_stop;

/// The real loopback PostgreSQL peer the dbproxy dials (§6 per-view rights).
#[cfg(feature = "python")]
#[path = "common/pg_upstream.rs"]
#[allow(dead_code)] // `port` is read by the database legs, not by this suite
mod pg_upstream;

/// The boot facade (`common/boot.rs`): `BootCommand` describes a boot, and `Running`
/// is the started one, with its streams and its requests.
#[path = "common/boot.rs"]
#[expect(dead_code, reason = "this suite uses a subset of the boot facade")]
mod boot;
use boot::BootCommand;
#[cfg(any(feature = "python", feature = "php"))]
use boot::Running;

/// The helpers every uid-0 leg shares (`common/root_legs.rs`): the runner, the root
/// guard, the boot's runtime environment, the refusal reader and the `ready` check.
#[path = "common/root_legs.rs"]
#[allow(dead_code)]
mod root_legs;
#[cfg(any(feature = "python", feature = "php"))]
use root_legs::require_root;
use root_legs::{BOOT, ROOT_RUNNER, RUNTIME_ENV, announced_ready, fixture_in, refusal_of};

#[cfg(feature = "python")]
#[path = "common/deployment.rs"]
mod deployment;
#[cfg(feature = "python")]
use deployment::WSGI_MANIFEST;

/// The view that burns CPU with no request open, shared with `e2e_dev.rs`.
#[cfg(feature = "python")]
#[path = "common/burn.rs"]
#[allow(dead_code)]
mod burn;

/// The Node discovery the heartbeat legs boot under: `BLASTIT_NODE`, else the
/// `~/.nvm` installs, else `PATH`, shared with the dev suites.
#[cfg(all(feature = "python", feature = "node"))]
#[path = "common/node_boot.rs"]
mod node_boot;

/// The HTTP client `node_boot` reads its boot's counters with, and the boot facade's.
#[path = "common/views.rs"]
#[allow(dead_code)]
mod views;

/// The websocket client the heartbeat legs speak the wire with.
#[cfg(all(feature = "python", feature = "node"))]
#[path = "common/ws_wire.rs"]
#[allow(dead_code)]
mod ws_wire;

/// The heartbeat app, shared with the dev legs so both boot the same bytes.
#[cfg(all(feature = "python", feature = "node"))]
#[path = "common/heartbeat_app.rs"]
mod heartbeat_app;

/// The loopback ports every fixture boots on.
#[path = "common/ports.rs"]
mod ports;

/// Writing the executable stand-ins a boot is pointed at.
#[path = "common/exec.rs"]
#[allow(dead_code)]
mod exec;

/// The settings this release retired, shared with `e2e_config_removed.rs`.
#[path = "common/retired.rs"]
#[allow(dead_code)]
mod retired;

#[cfg(feature = "python")]
#[path = "common/dev_roots.rs"]
mod dev_roots;

#[cfg(all(feature = "python", feature = "node"))]
use blastit_sys::node_binary::ACCESS_ACL;
use ports::{boot_on_free_port, free_port, lost_the_port};
use std::fs;
#[cfg(feature = "python")]
use std::net::TcpListener;
use std::net::TcpStream;
#[cfg(any(feature = "python", feature = "php"))]
use std::ops::{Deref, DerefMut};
#[cfg(feature = "php")]
use std::os::unix::fs::MetadataExt;
#[cfg(any(feature = "python", feature = "php"))]
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
#[cfg(any(feature = "python", feature = "php"))]
use std::path::PathBuf;
#[cfg(feature = "php")]
use std::process::Command;
use std::time::{Duration, Instant};

#[cfg(all(feature = "python", feature = "node"))]
use blastit_testkit::child;
use blastit_testkit::scratch::Scratch;

/// The bound a manifest that is a FIFO must be refused inside: a read that
/// blocks would otherwise hang the suite instead of failing it.
const NO_HANG: Duration = Duration::from_secs(15);
/// How long a killed probe may linger in `/proc` before the reap is the failure.
#[cfg(feature = "php")]
const REAPED: Duration = Duration::from_secs(2);

/// The route every fixture declares.
#[cfg(feature = "php")]
const ROUTE: &str = "app";

/// `ADR-0010` §4.1's package half: the sentence every PHP refusal carries.
#[cfg(feature = "php")]
const PACKAGES: &str = "install the PHP embed package";

/// §10.2's production refusal for an unacknowledged `body raw` route.
#[cfg(feature = "python")]
const RAW_REFUSAL: &str = "view \"upload\": body raw hands the request body to the application \
                            unvalidated, and the production path refuses it without the \
                            acknowledgement; write `body raw unvalidated` in that view, or \
                            declare the codec it takes (json, form, none)";

// ------------------------------------------------------------------ fixtures

/// A `0755` fixture directory holding `manifest` as its `Blastfile`, removed when
/// the case passes and kept with its files when it panics. It is rooted at
/// `temp_dir()` on purpose: `make e2e-root` runs these legs with `TMPDIR=/tmp/ev`,
/// and CI's `root-only` upload collects the `blastit-*` trees under that root.
fn fixture(tag: &str, manifest: &str) -> Scratch {
    fixture_in(&std::env::temp_dir(), tag, manifest)
}

/// Writes a `0755` stand-in executable at `rel` under `dir`, as a WSGI host probe expects.
#[cfg(feature = "python")]
fn stand_in(dir: &Scratch, rel: &str) -> PathBuf {
    let path = dir.path().join(rel);
    exec::write_executable(&path, "#!/bin/sh\nexit 0\n");
    path
}

/// This process's effective uid.
fn effective_uid() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// The binary under test.
const BLASTIT: &str = env!("CARGO_BIN_EXE_blastit");

/// Runs `program` with `args` in `dir` under `env`, bounded by `bound`. `program` is
/// the binary under test, or the copy a deployment would run (the uid-0 legs run a
/// staged copy with its shims beside it).
///
/// A boot that refused exits; a boot that served would run for ever, so the
/// bound is what turns "the gate never ran" into a failure instead of a hang.
fn run_bounded(
    program: &Path,
    dir: &Path,
    args: &[&str],
    env: &[(&str, &str)],
    bound: Duration,
) -> (Option<i32>, String, String) {
    let collected = one_shot(program, dir, args, env).run(bound);
    (
        collected.status.and_then(|status| status.code()),
        String::from_utf8_lossy(&collected.stdout).into_owned(),
        String::from_utf8_lossy(&collected.stderr).into_owned(),
    )
}

/// The command every one-shot case runs: `env_clear`, the runtime variables, the
/// watermark (a loaded host must not turn a refusal case into the watermark one), and
/// `env` on top.
fn one_shot(program: &Path, dir: &Path, args: &[&str], env: &[(&str, &str)]) -> BootCommand {
    let mut boot = BootCommand::new(program)
        .dir(dir)
        .args(args)
        .inherit(RUNTIME_ENV)
        .env("BLASTIT_MEM_HIGH_WATERMARK", "100");
    for (name, value) in env {
        boot = boot.env(name, value);
    }
    boot
}

/// [`run_bounded`] for `blastit dev` on a port the shared helper reserves, never
/// the default `8080`. A refusal exits before it binds; the retry covers only a
/// run whose output says it lost the port.
fn run_dev(dir: &Path, env: &[(&str, &str)], bound: Duration) -> (Option<i32>, String, String) {
    boot_on_free_port(
        |port| {
            let port = port.to_string();
            run_bounded(
                Path::new(BLASTIT),
                dir,
                &["dev", "--port", &port],
                env,
                bound,
            )
        },
        |(_, stdout, stderr): &(Option<i32>, String, String)| {
            lost_the_port(stdout) || lost_the_port(stderr)
        },
    )
}

// ------------------------------------------------------------- dev harness
// The `blastit dev` collector below is reachable from the WSGI **and** the PHP
// legs: a zero-feature build has no view to boot, so the whole harness is gated
// with them instead of failing closed on dead code.

/// A byte-identical spare to rename over a `libphp` or shim path mid-boot.
#[cfg(feature = "php")]
struct Swap {
    from: PathBuf,
    to: PathBuf,
}

/// A running `blastit dev`: the facade's [`Running`], reached through `Deref`, and
/// whether a PHP leg's rename ran inside the boot's stage-1 `execve`.
#[cfg(any(feature = "python", feature = "php"))]
struct Boot {
    running: Running,
    #[cfg(feature = "php")]
    swapped: bool,
}

#[cfg(any(feature = "python", feature = "php"))]
impl Deref for Boot {
    type Target = Running;

    fn deref(&self) -> &Running {
        &self.running
    }
}

#[cfg(any(feature = "python", feature = "php"))]
impl DerefMut for Boot {
    fn deref_mut(&mut self) -> &mut Running {
        &mut self.running
    }
}

#[cfg(any(feature = "python", feature = "php"))]
impl Boot {
    /// Starts `blastit dev` on a free port and waits for its first outcome, on a
    /// fresh port while the boot lost that port to another process.
    fn start(dir: &Path, env: &[(&str, &str)]) -> Self {
        Self::start_budgeted(dir, boot::lab::Forwarded::from_process(), env)
    }

    /// [`Boot::start`] with the case's own lab budgets, applied over the process's.
    fn start_budgeted(dir: &Path, budgets: boot::lab::Forwarded, env: &[(&str, &str)]) -> Self {
        let (boot, _) = boot_on_free_port(
            |port| {
                let mut boot = Self::wrap(
                    Self::command(dir, env, port)
                        .budgets(budgets.clone())
                        .spawn(port),
                );
                let lost = match boot.await_boot() {
                    Some(_) => {
                        // An exit is seen before its output is read: the lost-port
                        // line is only in the buffers once the readers have drained.
                        boot.drain_readers();
                        lost_the_port(&boot.all_text())
                    }
                    None => false,
                };
                (boot, lost)
            },
            |(_, lost): &(Self, bool)| *lost,
        );
        boot
    }

    /// The `blastit dev` command on `port` in `dir`, with `env` applied.
    fn command(dir: &Path, env: &[(&str, &str)], port: u16) -> BootCommand {
        let mut boot = BootCommand::new(BLASTIT)
            .dir(dir)
            .args(&["dev", "--port", &port.to_string(), "--no-reload"])
            .inherit(RUNTIME_ENV)
            .env("BLASTIT_MEM_HIGH_WATERMARK", "100")
            .env("BLASTIT_LOG_FORMAT", "json");
        for (name, value) in env {
            boot = boot.env(name, value);
        }
        boot
    }

    /// Wraps a started boot. No PHP leg's rename has run yet.
    fn wrap(running: Running) -> Self {
        Self {
            running,
            #[cfg(feature = "php")]
            swapped: false,
        }
    }

    /// Starts a boot and renames `swap.from` over `swap.to` while the boot is held
    /// inside the `execve` that turns stage 0 into stage 1.
    ///
    /// Stage 0 records the `libphp` and shim pins before that `execve`, and the
    /// kernel stops the boot inside it, with stage 1 mapped and not one
    /// instruction of it run (see `exec_stop`). So the rename lands after the
    /// record and before the re-open on every run, whatever the host is doing:
    /// there is no race to win, and a boot that is not refused by the pin has
    /// lost the pin. [`Self::swapped`] says whether the rename ran.
    #[cfg(feature = "php")]
    fn start_swapped_at_stage1(dir: &Path, env: &[(&str, &str)], swap: &Swap, port: u16) -> Self {
        let running = Self::command(dir, env, port)
            .configure(exec_stop::traced)
            .try_spawn(port)
            .unwrap_or_else(|err| {
                panic!(
                    "spawning `blastit dev` traced to hold it at its stage-1 `execve` needs ptrace \
                     of the test's own child (kernel.yama.ptrace_scope <= 2; at 2 the test also \
                     needs CAP_SYS_PTRACE): {err}"
                )
            });
        let mut boot = Self::wrap(running);
        boot.swapped = exec_stop::at_exec(
            boot.pid(),
            BOOT,
            |argv| argv.iter().any(|token| token == b"--stage=1"),
            || fs::rename(&swap.from, &swap.to),
        );
        boot
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Waits for the boot to announce `ready` or exit.
    fn await_boot(&mut self) -> Option<Option<i32>> {
        self.await_within(BOOT)
    }

    fn await_within(&mut self, bound: Duration) -> Option<Option<i32>> {
        let deadline = Instant::now() + bound;
        loop {
            if let Some(status) = self.child.try_wait().expect("waiting for the boot") {
                return Some(status.code());
            }
            if announced_ready(&self.stdout_text()) {
                return None;
            }
            assert!(
                Instant::now() < deadline,
                "`blastit dev` neither served nor refused within {bound:?}:\n{}\n{}",
                self.stdout_text(),
                self.stderr_text()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[cfg(feature = "php")]
    fn events(&self) -> Vec<serde_json::Value> {
        self.stdout_lines()
            .iter()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .collect()
    }

    /// The `app.output` sentences a stage-1 refusal emitted on stdout.
    #[cfg(feature = "php")]
    fn refusal(&self) -> String {
        self.events()
            .into_iter()
            .filter(|event| event["event"] == "app.output")
            .filter_map(|event| event["line"].as_str().map(ToOwned::to_owned))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[cfg(feature = "php")]
    fn children(&self) -> Vec<u32> {
        let path = format!("/proc/{}/task/{}/children", self.pid(), self.pid());
        fs::read_to_string(path)
            .unwrap_or_default()
            .split_whitespace()
            .filter_map(|pid| pid.parse().ok())
            .collect()
    }

    #[cfg(feature = "php")]
    fn swapped(&self) -> bool {
        self.swapped
    }

    /// Everything a refusal case reads, either stream.
    fn all_text(&self) -> String {
        format!("{}\n{}", self.stdout_text(), self.stderr_text())
    }

    fn stop(&mut self) {
        // `SIGTERM`, then 10 s for the boot to drain, then `SIGKILL`, reaped.
        let _ = self.terminate_within(Duration::from_secs(10));
    }
}

/// A boot that must never have served: no `ready`, nothing on the port.
#[cfg(feature = "php")]
fn assert_never_served(boot: &mut Boot, what: &str) {
    let events = boot.events();
    for name in ["ready", "process.spawned", "request", "runtime"] {
        assert!(
            !events.iter().any(|event| event["event"] == name),
            "{what}: a refused boot must not emit `{name}`: {}",
            boot.stdout_text()
        );
    }
    assert!(
        TcpStream::connect(("127.0.0.1", boot.port)).is_err(),
        "{what}: a refused boot left something listening on port {}",
        boot.port
    );
}

/// A one-shot production boot left `port` closed, so "it refused" is not only
/// "it printed `no ready`".
fn assert_port_closed(port: u16, what: &str) {
    assert!(
        TcpStream::connect(("127.0.0.1", port)).is_err(),
        "{what}: a refused boot left something listening on port {port}"
    );
}

// --------------------------------------------------------------- production

/// §6: production refuses **before serving** when the caller lacks the OS
/// isolation capabilities, and the refusal is the one that names them and the
/// fix — never the single-uid `dev` fallback.
///
/// This leg also pins the ordering the rest of the suite relies on: an unknown
/// preset is the command line's exit `2`, while a known one is accepted and
/// reaches stage 0's capability gate (exit `1`), so nothing in the preset
/// grammar can smuggle a boot past the isolation check.
#[test]
fn production_never_serves_without_isolation_privileges() {
    let dir = fixture(
        "caps",
        "app \"app\"\nentrypoint python \"app:application\"\n\nview home regex '/.*' {}\n",
    );

    let unknown = run_bounded(
        Path::new(BLASTIT),
        dir.path(),
        &["--preset", "compose-trafik"],
        &[],
        BOOT,
    );
    assert_eq!(unknown.0, Some(2), "{unknown:?}");
    assert!(unknown.1.is_empty(), "stdout: {}", unknown.1);
    for expected in [
        "there is no preset `compose-trafik`",
        "digitalocean-paas",
        "compose-traefik",
    ] {
        assert!(
            unknown.2.contains(expected),
            "the refusal names `{expected}`: {}",
            unknown.2
        );
    }

    // A known preset reaches stage 0 on a port nothing may bind: the boot must
    // refuse there, not serve.
    let port = free_port();
    let port_text = port.to_string();
    let known = run_bounded(
        Path::new(BLASTIT),
        dir.path(),
        &["--preset", "digitalocean-paas"],
        &[("PORT", &port_text)],
        BOOT,
    );
    assert_eq!(known.0, Some(1), "{known:?}");
    assert!(!announced_ready(&known.1), "nothing is served: {}", known.1);
    assert_port_closed(port, "the capability refusal");
    assert_ne!(
        effective_uid(),
        0,
        "production_never_serves_without_isolation_privileges needs an unprivileged caller: the \
         capability refusal cannot be produced as uid 0. Run it as a normal user, not under \
         `{}` (that runner executes only the `#[ignore]`d uid-0 legs)",
        ROOT_RUNNER
    );
    let refusal = refusal_of(&known.1, &known.2);
    for expected in [
        "init runs as uid",
        "cap_setuid",
        "cap_setgid",
        "cap_chown",
        "cap_fowner",
        "cap_kill",
        "cap_setpcap",
        "setcap",
        "blastit dev",
        "single-uid simulation, not a sandbox",
    ] {
        assert!(
            refusal.contains(expected),
            "the capability refusal names `{expected}`: {refusal}"
        );
    }
    // The `boot` event is still the boot's first line: it says it knows nothing
    // about a mode it could not read.
    let first = known
        .1
        .lines()
        .next()
        .unwrap_or_else(|| panic!("no first line: {}", known.1));
    let first: serde_json::Value = serde_json::from_str(first).expect("the first line is an event");
    assert_eq!(first["event"], "boot", "{first}");
    assert!(first.get("privilege").is_none(), "{first}");
    assert!(
        !refusal.contains(r#""privilege":"unprivileged-dev""#),
        "production never becomes dev: {refusal}"
    );
}

// ------------------------------------------------- retired settings in production
// A production boot gets past its capability gate only as uid 0, so these legs
// are `#[ignore]`d and run by `make e2e-root`. The same reader runs unprivileged
// under `blastit dev` in `e2e_config_removed.rs`.

/// The static-only Blastfile the retired-settings legs boot.
#[cfg(feature = "python")]
const STATIC_ONLY: &str = "static \"/\" {\n  root \"public\"\n}\n";

/// Starts a production `blastit` in `dir` as root, waits until it answers or
/// exits, kills it, and returns whether it answered with what it wrote.
#[cfg(feature = "python")]
fn production_answers(dir: &Path, env: &[(&str, &str)]) -> (bool, String, String) {
    boot_on_free_port(
        |port| production_answers_on(dir, env, port),
        |(answered, stdout, stderr): &(bool, String, String)| {
            !*answered && (lost_the_port(stdout) || lost_the_port(stderr))
        },
    )
}

/// One [`production_answers`] boot on `port`.
#[cfg(feature = "python")]
fn production_answers_on(dir: &Path, env: &[(&str, &str)], port: u16) -> (bool, String, String) {
    let mut running = one_shot(Path::new(BLASTIT), dir, &[], env)
        .env("PORT", port.to_string())
        .spawn(port);
    let deadline = Instant::now() + BOOT;
    let mut answered = false;
    while Instant::now() < deadline {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            answered = true;
            break;
        }
        if running
            .child
            .try_wait()
            .expect("the child's state")
            .is_some()
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    running.kill();
    (answered, running.stdout_text(), running.stderr_text())
}

/// `BLASTIT_TRUST_FORWARDED` in production (D5): refused before the listener
/// binds, on the one line that names its replacement.
#[cfg(feature = "python")]
#[test]
#[ignore = "needs uid 0: run `make e2e-root`"]
fn a_production_boot_that_sets_trust_forwarded_is_refused_before_it_binds() {
    assert_eq!(
        effective_uid(),
        0,
        "this leg runs a production boot as root: run it with `{ROOT_RUNNER}`"
    );
    let dir = fixture_in(&deployment::fixture_root(), "trust-forwarded", STATIC_ONLY);
    let port = free_port();
    let port_text = port.to_string();
    let (code, stdout, stderr) = run_bounded(
        Path::new(BLASTIT),
        dir.path(),
        &[],
        &[("PORT", &port_text), ("BLASTIT_TRUST_FORWARDED", "1")],
        BOOT,
    );
    assert_eq!(code, Some(1), "stdout={stdout} stderr={stderr}");
    let refusal = refusal_of(&stdout, &stderr);
    assert!(
        refusal.contains(retired::TRUST_FORWARDED_REFUSAL),
        "the refusal names the replacement: {refusal}"
    );
    assert!(!announced_ready(&stdout), "nothing is served: {stdout}");
    assert_port_closed(port, "the trust-forwarded refusal");
}

/// `BLASTIT_PHP_SHIM_DIR` is a development setting (`R8`): a production boot
/// neither reads nor refuses a relative one, and serves.
#[cfg(feature = "python")]
#[test]
#[ignore = "needs uid 0: run `make e2e-root`"]
fn a_relative_php_shim_dir_does_not_stop_a_production_boot() {
    assert_eq!(
        effective_uid(),
        0,
        "this leg runs a production boot as root: run it with `{ROOT_RUNNER}`"
    );
    let dir = fixture_in(&deployment::fixture_root(), "shim-relative", STATIC_ONLY);
    dir.write("public/index.html", "ok\n");
    let (answered, stdout, stderr) =
        production_answers(dir.path(), &[("BLASTIT_PHP_SHIM_DIR", "shims")]);
    let text = format!("{stdout}{stderr}");
    assert!(answered, "a production boot must serve: {text}");
    assert!(
        !text.contains("BLASTIT_PHP_SHIM_DIR"),
        "production never names the development shim directory: {text}"
    );
}

/// The removed `BLASTIT_FQ_*` knobs and the retired `BLASTIT_FQ_BURST` are
/// ignored in production: the boot serves and names none of them.
#[cfg(feature = "python")]
#[test]
#[ignore = "needs uid 0: run `make e2e-root`"]
fn the_retired_fq_knobs_do_not_stop_a_production_boot() {
    assert_eq!(
        effective_uid(),
        0,
        "this leg runs a production boot as root: run it with `{ROOT_RUNNER}`"
    );
    let dir = fixture_in(&deployment::fixture_root(), "fq-retired", STATIC_ONLY);
    dir.write("public/index.html", "ok\n");
    let mut env = vec![("BLASTIT_FAIR_QUEUING", "on")];
    env.extend_from_slice(retired::RETIRED_FQ);
    let (answered, stdout, stderr) = production_answers(dir.path(), &env);
    let text = format!("{stdout}{stderr}");
    assert!(answered, "a production boot must serve: {text}");
    assert!(
        !text.contains("BLASTIT_FQ_"),
        "a retired knob is ignored with no warning: {text}"
    );
}

/// §6: the manifest must be a plain file. A FIFO with no writer would block a
/// `read_to_string` for ever, so every entry point stats before it opens — and
/// this leg's bound is the assertion that the refusal never waits.
#[test]
fn a_blastfile_that_is_a_fifo_is_refused_without_reading_it() {
    let dir = fixture("fifo", "");
    let fifo = dir.path().join("Blastfile");
    fs::remove_file(&fifo).expect("remove the fixture file");
    let path = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).expect("a path");
    // SAFETY: `path` is a NUL-terminated path in a live buffer; `mkfifo` takes
    // a mode and touches no Rust memory.
    assert_eq!(
        unsafe { libc::mkfifo(path.as_ptr(), 0o644) },
        0,
        "mkfifo: {}",
        std::io::Error::last_os_error()
    );

    let started = Instant::now();
    let (code, stdout, stderr) = run_dev(dir.path(), &[], NO_HANG);
    assert_eq!(code, Some(1), "stdout={stdout:?} stderr={stderr:?}");
    assert!(
        started.elapsed() < NO_HANG,
        "a FIFO with no writer must not be opened: {:?}",
        started.elapsed()
    );
    assert!(
        stdout.is_empty(),
        "a startup error writes nothing on stdout"
    );
    assert!(
        stderr.contains("is not a regular file") && stderr.contains("Blastfile"),
        "the refusal says what the file must be: {stderr}"
    );
    assert!(
        !stderr.contains("init runs as uid"),
        "the file is refused before any capability question: {stderr}"
    );
}

/// §6: a tree a view uid can write is refused at boot, and the refusal names the
/// directory (and the entry it would take over) with the `chmod go-w` fix.
///
/// Needs root: an unprivileged process never reaches the `Production` gate, so
/// the two writable shapes and the accepted group-class twin are root-only, so
/// the leg is `#[ignore]`d for `cargo test` and run by `make e2e-root`; run as
/// another user with `--ignored` it fails, naming that command.
#[cfg(feature = "python")]
#[test]
#[ignore = "needs uid 0: run `make e2e-root`"]
fn a_tree_another_uid_can_write_is_refused_before_serving() {
    require_root("a_tree_another_uid_can_write_is_refused_before_serving");
    // Under a directory only root can write: a `/tmp` parent would itself be the
    // refused ancestor, and the leg is about the entries below it.
    let dir = fixture_in(
        &deployment::fixture_root(),
        "writable",
        "app \"app\"\nentrypoint python \"app:application\"\n\nview home regex '/.*' {}\n",
    );
    dir.write(
        "app.py",
        "def application(environ, start_response):\n    pass\n",
    );
    let manifest = dir.path().join("Blastfile");
    let staged = deployment::StagedBinary::new("writable");
    let walk = |start: &Path, base: &str, mode: u32| {
        fs::set_permissions(start, fs::Permissions::from_mode(mode)).expect("a mode");
        run_bounded(
            &staged.path(),
            start,
            &[],
            &[
                ("BLASTIT_APP", "app:application"),
                ("BLASTIT_MANIFEST", &manifest.to_string_lossy()),
                ("PYTHONPATH", &dir.path().to_string_lossy()),
                ("BLASTIT_UID_BASE", base),
                ("BLASTIT_LOG_FORMAT", "json"),
            ],
            BOOT,
        )
    };

    // The working directory itself, 0777 and 1777 (the sticky bit is answered,
    // not obeyed: its owner can still rename the entry below it).
    let cwd = dir.path().join("cwd");
    blastit_testkit::fs::create_dirs(&cwd).expect("a cwd");
    for mode in [0o777, 0o1777] {
        let (code, stdout, stderr) = walk(&cwd, "48300", mode);
        let refusal = refusal_of(&stdout, &stderr);
        assert_eq!(code, Some(1), "mode {mode:o}: {refusal}");
        assert!(
            refusal.contains("is writable by another uid"),
            "mode {mode:o}: {refusal}"
        );
        assert!(
            refusal.contains(&cwd.display().to_string()),
            "mode {mode:o}: the directory is named: {refusal}"
        );
        assert!(
            refusal.contains("chmod go-w") && refusal.contains("sys.path"),
            "mode {mode:o}: the fix and the reason: {refusal}"
        );
        assert!(!announced_ready(&stdout), "mode {mode:o}: {stdout}");
        if mode == 0o1777 {
            assert!(
                refusal.contains("sticky"),
                "the sticky bit is answered: {refusal}"
            );
        }
    }

    // An ancestor: `<parent>/sub`, with `<parent>` 0777 and `sub` 0755. Nothing
    // about `sub` is wrong, but a view uid can replace it.
    let parent = dir.path().join("parent");
    let started_in = parent.join("sub");
    blastit_testkit::fs::create_dirs(&started_in).expect("the started-in directory");
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o777)).expect("a writable parent");
    fs::set_permissions(&started_in, fs::Permissions::from_mode(0o755)).expect("a plain subdir");
    let (code, stdout, stderr) = walk(&started_in, "48700", 0o755);
    let refusal = refusal_of(&stdout, &stderr);
    assert_eq!(code, Some(1), "{refusal}");
    assert!(
        refusal.contains(&parent.display().to_string())
            && refusal.contains(&started_in.display().to_string())
            && refusal.contains("chmod go-w"),
        "the ancestor is named, with the entry it would take over: {refusal}"
    );

    // An entry only `PYTHONPATH` names is imported through exactly as much: a
    // `0777` directory there is a hole even when the working directory is fine,
    // and the refusal says where the entry comes from.
    let shared = dir.path().join("shared");
    blastit_testkit::fs::create_dirs(&shared).expect("a shared directory");
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o777)).expect("a writable shared");
    let python_path = format!("{}:{}", dir.path().display(), shared.display());
    for mode in [0o777, 0o755] {
        fs::set_permissions(&shared, fs::Permissions::from_mode(mode)).expect("a mode");
        let (code, stdout, stderr) = run_bounded(
            &staged.path(),
            dir.path(),
            &[],
            &[
                ("BLASTIT_APP", "app:application"),
                ("BLASTIT_MANIFEST", &manifest.to_string_lossy()),
                ("PYTHONPATH", &python_path),
                ("BLASTIT_UID_BASE", "48600"),
                ("BLASTIT_PRELOAD", "no.such.module"),
                ("BLASTIT_LOG_FORMAT", "json"),
            ],
            BOOT,
        );
        let refusal = refusal_of(&stdout, &stderr);
        assert_eq!(code, Some(1), "mode {mode:o}: {refusal}");
        if mode == 0o777 {
            assert!(
                refusal.contains("is writable by another uid")
                    && refusal.contains(&shared.display().to_string())
                    && refusal.contains("PYTHONPATH"),
                "the PYTHONPATH entry is named with its provenance: {refusal}"
            );
        } else {
            assert!(
                !refusal.contains("is writable by another uid"),
                "0755 is not a hole: {refusal}"
            );
            assert!(
                refusal.contains("BLASTIT_PRELOAD"),
                "and the boot stopped at the step after the check: {refusal}"
            );
        }
    }

    // The accepted twin: `root:<view uid> 0750` is readable by the view through
    // its own gid, so a boot that guesses from the mode bits refuses a working
    // install. The boot is made to fail *after* the check, on a missing module.
    let base = 48_400;
    std::os::unix::fs::chown(dir.path(), Some(0), Some(base + 1000)).expect("a group");
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o750)).expect("a group mode");
    let (code, stdout, stderr) = run_bounded(
        &staged.path(),
        dir.path(),
        &[],
        &[
            ("BLASTIT_APP", "app:application"),
            ("BLASTIT_MANIFEST", &manifest.to_string_lossy()),
            ("PYTHONPATH", &dir.path().to_string_lossy()),
            ("BLASTIT_UID_BASE", "48400"),
            ("BLASTIT_PRELOAD", "no.such.module"),
            ("BLASTIT_LOG_FORMAT", "json"),
        ],
        BOOT,
    );
    let refusal = refusal_of(&stdout, &stderr);
    assert_eq!(code, Some(1), "{refusal}");
    assert!(
        !refusal.contains("is not readable"),
        "the view's own group reaches it: {refusal}"
    );
    assert!(
        refusal.contains("BLASTIT_PRELOAD"),
        "and the boot stopped at the step after the check: {refusal}"
    );
}

// ---------------------------------------------------- environment & config

/// §6/§5.3: every environment refusal lands in **one** boot, one line each,
/// naming the variable and never its value.
#[test]
fn one_boot_reports_every_environment_refusal_by_name_only() {
    const SECRET: &str = "S3NT1NEL-d0-not-log-me";
    let dir = fixture(
        "env-refusals",
        "\
postgres $DATABASE_URL
postgres analytics $DATABASE_URL
postgres reports $REPORTS_IDENTITY
postgres reserved $BLASTIT_DATABASE
postgres multi $MULTI_URL

static \"/\" { root \"public\" }
",
    );
    dir.write("public/index.html", "ok\n");

    let (code, stdout, stderr) = run_dev(
        dir.path(),
        &[
            (
                "DATABASE_URL",
                &format!("postgresql://real:{SECRET}@db.example.com:5432/shop?sslmode=disable"),
            ),
            (
                "MULTI_URL",
                &format!("postgresql://real:{SECRET}@h1.example.com,h2.example.com:5432/shop"),
            ),
            ("BLASTIT_DATABASE", "postgresql://u:secret@x:5432/db"),
        ],
        BOOT,
    );
    assert_eq!(code, Some(1), "stdout={stdout:?} stderr={stderr:?}");
    assert!(
        stdout.is_empty(),
        "a startup error writes nothing on stdout"
    );
    let lines: Vec<&str> = stderr
        .lines()
        .filter(|line| line.trim_start().starts_with("- "))
        .collect();
    assert_eq!(lines.len(), 4, "one line each, one boot:\n{stderr}");
    for expected in [
        "output \"DATABASE_URL\": produced by proxy \"analytics\" and proxy \"db\"",
        "proxy \"reports\" input \"url\": environment variable \"REPORTS_IDENTITY\" is not set",
        "proxy \"reserved\" output \"BLASTIT_DATABASE\": an output must not name a BLASTIT_ variable",
        "proxy \"multi\" input \"url\": variable \"MULTI_URL\" names more than one host; \
         multi-host input is not supported",
    ] {
        assert!(
            stderr.contains(expected),
            "the boot names `{expected}`:\n{stderr}"
        );
    }
    assert!(
        !stderr.contains(SECRET),
        "a refusal never carries a value from the environment:\n{stderr}"
    );
    assert!(
        !stderr.contains("environment rewrite has 1 error"),
        "the boot reports them together, not one per attempt:\n{stderr}"
    );
}

/// §6/§5.3: `BLASTIT_*` never reaches a worker, a stripped name is gone, and an
/// injected default never overrides a value that is already set.
#[cfg(feature = "python")]
#[test]
fn the_worker_environment_drops_blastit_and_keeps_a_present_default() {
    const APP: &str = r#"
import json
import os


def application(environ, start_response):
    body = json.dumps({"env": dict(os.environ)}).encode()
    start_response("200 OK", [("Content-Type", "application/json"),
                              ("Content-Length", str(len(body)))])
    return [body]
"#;
    let dir = fixture(
        "worker-env",
        "\
app \"app\"
entrypoint python \"app:application\"

postgres $DATABASE_URL

view home regex '.*' {}
",
    );
    dir.write("app.py", APP);
    let mut boot = Boot::start(
        dir.path(),
        &[
            (
                "DATABASE_URL",
                "postgresql://real:secret@127.0.0.1:5432/shop?sslmode=disable",
            ),
            ("BLASTIT_SECRET_MARKER", "must-not-reach-a-view"),
            ("STRIP_ME", "strip-me-too"),
            ("BLASTIT_ENV_STRIP", "STRIP_ME"),
            // The injected default is `1`; a value already set must survive.
            ("PYTHONDONTWRITEBYTECODE", "0"),
        ],
    );
    assert!(
        boot.await_boot().is_none(),
        "the boot must serve: {}",
        boot.stderr_text()
    );
    let body = boot.get("/").body;
    let value: serde_json::Value = serde_json::from_str(&body).expect("the app's JSON body");
    let env = value["env"].as_object().expect("the worker's environment");
    assert!(
        !env.keys().any(|name| name.starts_with("BLASTIT_")),
        "a BLASTIT_* variable reached a worker: {env:?}"
    );
    assert!(
        env.get("STRIP_ME").is_none() && env.get("BLASTIT_ENV_STRIP").is_none(),
        "a stripped name reached a worker: {env:?}"
    );
    assert_eq!(
        env.get("PYTHONDONTWRITEBYTECODE").and_then(|v| v.as_str()),
        Some("0"),
        "an injected default must not overwrite a present value: {env:?}"
    );
    assert!(
        env.get("DATABASE_URL")
            .and_then(|v| v.as_str())
            .is_some_and(|url| !url.contains("secret")),
        "the real credential reached a worker: {env:?}"
    );
    boot.stop();
}

/// §4/§6: a `PORT` that is not a port is a configuration refusal (`2`, the public
/// command-line status, `cli-ux.md` §5.7) — the real process, stdout empty, and the
/// value named on stderr — not a serve that silently picks another one.
#[test]
fn a_port_that_is_not_a_port_is_a_refusal_that_names_the_value() {
    let dir = fixture("bad-port", "");
    // `PORT=70000` is refused by the CLI before anything binds, so this case
    // takes no `--port`: the refusal is the point, not a port.
    let (code, stdout, stderr) = run_bounded(
        Path::new(BLASTIT),
        dir.path(),
        &["dev"],
        &[("PORT", "70000")],
        BOOT,
    );
    assert_eq!(code, Some(2), "stdout={stdout:?} stderr={stderr:?}");
    assert!(
        stdout.is_empty(),
        "a CLI failure writes nothing: {stdout:?}"
    );
    assert!(stderr.contains("PORT"), "{stderr}");
    assert!(
        stderr.contains("70000"),
        "the refusal names the value: {stderr}"
    );
}

/// §4/§5: `blastit dev` and `blastit check` never read an exported
/// `BLASTIT_PRESET`, while the production path does — so a shell that happens to
/// export a deployment's preset cannot change what a developer sees, and cannot
/// quietly disarm the seccomp gate either.
///
/// The production half of this leg is `an_environment_driven_abort_is_a_real_exit_code`
/// below; here the promise is that `dev` *starts*.
#[cfg(feature = "python")]
#[test]
fn dev_ignores_an_exported_preset_and_an_unknown_one() {
    const APP: &str = "
def application(environ, start_response):
    start_response(\"200 OK\", [(\"Content-Length\", \"0\")])
    return [b\"\"]
";
    let dir = fixture("dev-preset", WSGI_MANIFEST);
    dir.write("app.py", APP);

    for (label, preset) in [
        ("a known preset with the gate off", "compose-traefik"),
        ("an unknown preset", "compose-trafik"),
    ] {
        let mut boot = Boot::start(
            dir.path(),
            &[("BLASTIT_PRESET", preset), ("BLASTIT_SECCOMP", "0")],
        );
        assert!(
            boot.await_boot().is_none(),
            "{label}: `blastit dev` must serve, not read the variable: {}",
            boot.all_text()
        );
        assert!(
            boot.get("/").status == 200,
            "{label}: it answers: {}",
            boot.stdout_text()
        );
        boot.stop();
    }
}

/// §4: an empty directory names the **missing manifest** before it blames the
/// app setting; a manifest that exists but declares no `app` is the setting's
/// own refusal.
#[cfg(feature = "python")]
#[test]
fn an_empty_directory_names_the_missing_manifest_before_the_app() {
    let dir = fixture("no-manifest", "");
    fs::remove_file(dir.path().join("Blastfile")).expect("the empty fixture has no manifest");

    let (code, stdout, stderr) = run_dev(dir.path(), &[], BOOT);
    assert_eq!(code, Some(1), "{stdout:?} {stderr:?}");
    assert!(
        stdout.is_empty(),
        "a startup error writes nothing: {stdout:?}"
    );
    assert!(stderr.contains("./Blastfile"), "{stderr}");
    assert!(
        !stderr.contains("BLASTIT_APP"),
        "the file is missing, not the app: {stderr}"
    );

    fs::write(dir.path().join("Blastfile"), "view home GET \"/\" {}\n")
        .expect("a manifest with no app");
    let (code, _, stderr) = run_dev(dir.path(), &[], BOOT);
    assert_eq!(code, Some(1), "{stderr:?}");
    assert!(stderr.contains("BLASTIT_APP"), "{stderr}");
    assert!(
        !stderr.contains("No such file"),
        "the manifest exists, so nothing is missing: {stderr}"
    );
}

/// §6: a `BLASTIT_SECCOMP=0` next to a preset never reaches a running server —
/// and where the boot gets far enough to read the configuration, it says which
/// variable it refused rather than dying on an `EPERM` nobody can place.
#[cfg(feature = "python")]
#[test]
fn an_environment_driven_abort_is_a_real_exit_code_and_names_its_cause() {
    let dir = fixture("seccomp", WSGI_MANIFEST);
    dir.write(
        "app.py",
        "
def application(environ, start_response):
    start_response(\"200 OK\", [(\"Content-Length\", \"0\")])
    return [b\"\"]
",
    );
    let (code, stdout, stderr) = run_bounded(
        Path::new(BLASTIT),
        dir.path(),
        &[],
        &[
            ("BLASTIT_PRESET", "compose-traefik"),
            ("BLASTIT_SECCOMP", "0"),
        ],
        BOOT,
    );
    assert_eq!(code, Some(1), "{stdout:?} {stderr:?}");
    let combined = format!("{stdout}{stderr}");
    assert!(
        !combined.contains(r#""event":"ready""#),
        "the boot aborts before serving: {combined}"
    );
    if combined.contains(r#""stage":"config""#) {
        assert!(
            combined.contains("BLASTIT_SECCOMP"),
            "the abort names the gate: {combined}"
        );
    }
}

// ------------------------------------------------------------ WSGI host

/// §6/§2: the WSGI host's refusals, verbatim: an unsupported minor and a
/// free-threaded build. The prefix without a shared `libpython` is proved in a
/// container that really lacks one (`e2e/run_prod.py`, leg `no libpython`).
#[cfg(feature = "python")]
#[test]
fn an_unusable_cpython_is_refused_with_its_documented_sentences() {
    let dir = fixture("py-refusals", WSGI_MANIFEST);
    dir.write(
        "app.py",
        "def application(environ, start_response):\n    pass\n",
    );
    let run = |value: &str| {
        boot_on_free_port(
            |port| {
                run_bounded(
                    Path::new(BLASTIT),
                    dir.path(),
                    &["dev", "--no-reload", "--port", &port.to_string()],
                    &[("BLASTIT_PYTHON", value)],
                    BOOT,
                )
            },
            |(_, stdout, stderr): &(Option<i32>, String, String)| {
                lost_the_port(stdout) || lost_the_port(stderr)
            },
        )
    };

    let old = stand_in(&dir, "py312/bin/python3.12");
    let (code, stdout, stderr) = run(&old.to_string_lossy());
    assert_eq!(code, Some(1), "stdout={stdout:?} stderr={stderr:?}");
    let sentence = format!(
        "blastit dev: CPython 3.12 at {} is not supported for WSGI views (CPython 3.13, 3.14, 3.15 and 3.16 are supported; Python 3.12+ runs blastit check, fmt, and fold): run uv python install 3.15 && uv venv --python 3.15 --clear && uv sync",
        old.display()
    );
    assert!(
        stderr.lines().any(|line| line == sentence),
        "the refusal is `{sentence}`: {stderr}"
    );

    let free = stand_in(&dir, "pyt/bin/python3.14t");
    let (_, _, stderr) = run(&free.to_string_lossy());
    for expected in [
        "CPython 3.14t at",
        "is free-threaded and cannot serve WSGI views",
        "uv python install cpython-3.15",
    ] {
        assert!(
            stderr.contains(expected),
            "the refusal names `{expected}`: {stderr}"
        );
    }
}

// ---------------------------------------------- §6 per-view containment (WSGI)

/// The WSGI app the containment legs serve: it connects through the route's own
/// PostgreSQL socket and reports the errno, so an ungranted route's missing
/// socket and an `egress = false` view's `EPERM` are measured, not inferred.
#[cfg(feature = "python")]
const PG_APP: &str = r#"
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


def _ready(sock):
    while True:
        header = _read_exact(sock, 5)
        length = struct.unpack("!I", header[1:])[0]
        body = _read_exact(sock, length - 4)
        if header[:1] == b"E":
            raise RuntimeError("pg: " + body.decode("utf-8", "replace"))
        if header[:1] == b"Z":
            return


def pg(sql):
    url = os.environ["DATABASE_URL"]
    query = url.split("?", 1)[1] if "?" in url else ""
    params = {}
    for part in query.split("&"):
        if "=" in part:
            name, value = part.split("=", 1)
            params[name] = value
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
    _ready(sock)
    body = sql.encode() + b"\0"
    sock.sendall(b"Q" + struct.pack("!I", len(body) + 4) + body)
    _ready(sock)
    sock.close()


def pg_state(sql):
    try:
        pg(sql)
        return {"ok": True}
    except RuntimeError as err:
        fields = {}
        for part in str(err).split("\x00"):
            if len(part) > 1:
                fields[part[0]] = part[1:]
        return {"ok": False, "sqlstate": fields.get("C")}


def application(environ, start_response):
    path = environ.get("PATH_INFO", "/")
    try:
        if path.endswith("/inet"):
            try:
                probe = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
                probe.close()
                payload = {"ok": True}
            except OSError as err:
                payload = {"errno": err.errno}
        elif path.endswith("/state"):
            payload = pg_state("SELECT 1")
        else:
            try:
                pg("SELECT 1")
                payload = {"ok": True}
            except OSError as err:
                payload = {"errno": err.errno}
        body = json.dumps(payload).encode()
        status = "200 OK"
    except Exception as err:  # noqa: BLE001 - the body is the diagnosis
        body = json.dumps({"error": str(err)}).encode()
        status = "500 Internal Server Error"
    start_response(status, [("Content-Type", "application/json"),
                            ("Content-Length", str(len(body)))])
    return [body]
"#;

/// A manifest with one `postgres` store and the routes a containment leg needs.
#[cfg(feature = "python")]
fn pg_manifest(routes: &str) -> String {
    format!(
        "app \"app\"\nentrypoint python \"app:application\"\n\npostgres $DATABASE_URL\n\n{routes}"
    )
}

/// The `DATABASE_URL` a leg hands the child: a real-looking credential for a
/// `PgUpstream` that answers trust authentication, TLS off because it is loopback.
#[cfg(feature = "python")]
fn database_url(server: &pg_upstream::PgUpstream) -> String {
    format!(
        "postgresql://real-user:real-secret@127.0.0.1:{}/shop?sslmode=disable",
        server.port()
    )
}

/// The JSON body of a served response.
#[cfg(feature = "python")]
fn json_body(response: &views::Response) -> serde_json::Value {
    serde_json::from_str(&response.body).unwrap_or_else(|err| panic!("{err}: {}", response.body))
}

/// §6: only a route with a grant gets a PostgreSQL socket; the ungranted route
/// gets `ENOENT`, and both the socket (`0600`) and the route's directory
/// (`0700`) are private to it.
#[cfg(feature = "python")]
#[test]
fn only_a_granted_route_gets_a_pg_socket() {
    let before = dev_roots::snapshot();
    let server = pg_upstream::PgUpstream::start();
    let url = database_url(&server);
    let dir = fixture(
        "pg-sockets",
        &pg_manifest(
            "\
view granted regex '/granted/.*' {
    postgres {
        query 'SELECT 1'
    }
}

view ungranted regex '/ungranted/.*' {}
",
        ),
    );
    dir.write("app.py", PG_APP);
    let mut boot = Boot::start(dir.path(), &[("DATABASE_URL", &url)]);
    assert!(
        boot.await_boot().is_none(),
        "the boot must serve: {}",
        boot.all_text()
    );

    assert_eq!(json_body(&boot.get("/granted/x"))["ok"], true);
    assert!(
        server
            .statements()
            .iter()
            .any(|statement| statement.contains("SELECT 1")),
        "the granted statement reached the upstream: {:?}",
        server.statements()
    );
    assert!(
        server
            .startups()
            .iter()
            .any(|startup| startup.user == "real-user"),
        "dbproxy authenticated with the proxy's real user: {:?}",
        server.startups()
    );
    let refused = json_body(&boot.get("/ungranted/x"));
    assert_eq!(
        refused["errno"].as_i64(),
        Some(i64::from(libc::ENOENT)),
        "an ungranted route has no socket: {refused}\n{}",
        boot.all_text()
    );

    let root = dev_roots::created_by(&before, boot.pid());
    let granted = root.join("views/0/.s.PGSQL.5432");
    let ungranted = root.join("views/1/.s.PGSQL.5432");
    assert_eq!(
        fs::metadata(&granted)
            .expect("the granted route's socket")
            .permissions()
            .mode()
            & 0o777,
        0o600,
        "the socket is 0600"
    );
    assert_eq!(
        fs::metadata(root.join("views/1"))
            .expect("the route directory")
            .permissions()
            .mode()
            & 0o777,
        0o700,
        "each route directory is private"
    );
    assert_eq!(
        fs::metadata(&ungranted).err().map(|err| err.kind()),
        Some(std::io::ErrorKind::NotFound),
        "an ungranted route must have no socket: {ungranted:?}"
    );
    boot.stop();
}

/// §6: `postgres {}` gives the route a listener that denies every statement, so
/// the app reaches PostgreSQL's `42501` instead of a missing socket — and the
/// granted twin still passes the same statement.
#[cfg(feature = "python")]
#[test]
fn an_empty_grant_gets_a_denying_listener() {
    let before = dev_roots::snapshot();
    let server = pg_upstream::PgUpstream::start();
    let url = database_url(&server);
    let dir = fixture(
        "pg-denying",
        &pg_manifest(
            "\
view locked regex '/locked/.*' {
    postgres {}
}

view open regex '/open/.*' {
    postgres {
        query 'SELECT 1'
    }
}
",
        ),
    );
    dir.write("app.py", PG_APP);
    let mut boot = Boot::start(dir.path(), &[("DATABASE_URL", &url)]);
    assert!(
        boot.await_boot().is_none(),
        "the boot must serve: {}",
        boot.all_text()
    );

    let denied = json_body(&boot.get("/locked/state"));
    assert_eq!(
        denied["sqlstate"].as_str(),
        Some("42501"),
        "an empty grant denies with SQLSTATE 42501: {denied}\n{}",
        boot.all_text()
    );
    assert_eq!(
        json_body(&boot.get("/open/state"))["ok"],
        true,
        "the granted route still passes `SELECT 1`:\n{}",
        boot.all_text()
    );
    assert_eq!(
        fs::metadata(dev_roots::created_by(&before, boot.pid()).join("views/0/.s.PGSQL.5432"))
            .expect("the empty grant's socket exists")
            .permissions()
            .mode()
            & 0o777,
        0o600,
        "the denying listener is 0600"
    );
    boot.stop();
}

/// §6: `egress = false` refuses `socket(AF_INET)` with `EPERM`/`ENOSYS`, and the
/// `egress any` twin may open one.
#[cfg(feature = "python")]
#[test]
fn an_egress_false_view_cannot_open_inet() {
    let server = pg_upstream::PgUpstream::start();
    let url = database_url(&server);
    let dir = fixture(
        "egress",
        &pg_manifest(
            "\
view closed regex '/closed/.*' {}

view open regex '/open/.*' {
    egress any
}
",
        ),
    );
    dir.write("app.py", PG_APP);
    let mut boot = Boot::start(dir.path(), &[("DATABASE_URL", &url)]);
    assert!(
        boot.await_boot().is_none(),
        "the boot must serve: {}",
        boot.all_text()
    );

    let closed = json_body(&boot.get("/closed/inet"));
    let errno = closed["errno"].as_i64().unwrap_or(0);
    assert!(
        errno == i64::from(libc::EPERM) || errno == i64::from(libc::ENOSYS),
        "an egress = false view must get EPERM or ENOSYS, got {closed}\n{}",
        boot.all_text()
    );
    assert_eq!(
        json_body(&boot.get("/open/inet"))["ok"],
        true,
        "an egress = true view may create AF_INET sockets"
    );
    boot.stop();
}

/// §6/`R22`: a JSON boot never carries a `port` key, at any depth — the address
/// is the operator's setting, not something the event stream re-publishes.
#[cfg(feature = "python")]
#[test]
fn json_events_never_carry_a_port_key() {
    fn assert_no_port_key(value: &serde_json::Value, raw: &str) {
        match value {
            serde_json::Value::Object(map) => {
                assert!(
                    !map.contains_key("port"),
                    "a log event must never carry a `port` key: {raw}"
                );
                for child in map.values() {
                    assert_no_port_key(child, raw);
                }
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    assert_no_port_key(item, raw);
                }
            }
            _ => {}
        }
    }

    let dir = fixture("no-port", WSGI_MANIFEST);
    dir.write(
        "app.py",
        "def application(environ, start_response):\n    pass\n",
    );
    let mut boot = Boot::start(dir.path(), &[]);
    assert!(
        boot.await_boot().is_none(),
        "the boot must serve: {}",
        boot.all_text()
    );
    let lines = boot.stdout_text();
    let mut events = 0;
    for line in lines.lines() {
        if let Ok(event) = serde_json::from_str::<serde_json::Value>(line) {
            events += 1;
            assert_no_port_key(&event, line);
        }
    }
    assert!(events > 0, "the boot wrote no events: {lines}");
    boot.stop();
}

/// §6: a `dev` launch whose port is taken refuses by naming the bind failure —
/// the classifier the deleted suite's retry loop was built on, now pinned
/// against the real binary instead of the harness.
#[cfg(feature = "python")]
#[test]
fn a_dev_boot_on_an_occupied_port_names_the_bind_failure() {
    let held = TcpListener::bind(("127.0.0.1", 0)).expect("an occupied port");
    let port = held.local_addr().expect("the address").port();
    let dir = fixture("occupied-port", WSGI_MANIFEST);
    dir.write(
        "app.py",
        "def application(environ, start_response):\n    pass\n",
    );
    let (code, stdout, stderr) = run_bounded(
        Path::new(BLASTIT),
        dir.path(),
        &["dev", "--port", &port.to_string(), "--no-reload"],
        &[],
        BOOT,
    );
    drop(held);
    assert_eq!(code, Some(1), "stdout={stdout:?} stderr={stderr:?}");
    let all = format!("{stdout}\n{stderr}");
    assert!(
        all.contains(&format!(":{port}:")) && lost_the_port(&all),
        "the refusal names the port and the reason: {all}"
    );
    assert!(!announced_ready(&stdout), "nothing is served: {stdout}");
}

// -------------------------------------------- §6 deployment: per-view identity

/// The app every deployment leg serves: it reports the identity and the
/// environment a **view worker** really got.
#[cfg(feature = "python")]
const DEPLOYED_APP: &str = r#"
import json
import os


def application(environ, start_response):
    body = json.dumps({
        "uid": os.getuid(),
        "pid": os.getpid(),
        "gid": os.getgid(),
        "route": environ.get("blastit.route"),
        "home": os.environ.get("HOME"),
        "tmpdir": os.environ.get("TMPDIR"),
        "cwd": os.getcwd(),
        "blastit": sorted(k for k in os.environ if k.startswith("BLASTIT_")),
        "remote_addr": environ.get("REMOTE_ADDR"),
        "remote_port": environ.get("REMOTE_PORT"),
    }).encode()
    start_response("200 OK", [("Content-Type", "application/json"),
                              ("Content-Length", str(len(body)))])
    return [body]
"#;

/// Two views, so "one route, one identity" can be observed at all.
#[cfg(feature = "python")]
const TWO_VIEWS: &str = "\
view one \"/\", \"/one\" {}

view two regex '/two/.*' {}
";

/// The uid base every deployment leg uses; the views are `base + 1000`, `+1001`.
#[cfg(feature = "python")]
const DEPLOY_UID_BASE: u32 = 52_000;

/// Starts a deployment boot as root; it fails, naming `make e2e-root`, anywhere else.
#[cfg(feature = "python")]
fn deployed(tag: &str, args: &[&str], env: &[(&str, &str)]) -> deployment::Deployment {
    deployment::Deployment::start(
        tag,
        DEPLOY_UID_BASE,
        TWO_VIEWS,
        &[("app.py", DEPLOYED_APP)],
        env,
        args,
    )
}

/// The JSON body a deployment view answered with.
#[cfg(feature = "python")]
fn deployed_body(response: &views::Response) -> serde_json::Value {
    assert_eq!(response.status, 200, "{}", response.body);
    serde_json::from_str(&response.body).expect("the view's JSON body")
}

/// §6: every view runs under its **own** OS user identity, in its own scratch
/// directory, with no `BLASTIT_*` variable and the client's address and port as
/// two CGI keys — the deployment path, as root, on the real binary.
#[cfg(feature = "python")]
#[test]
#[ignore = "needs uid 0: run `make e2e-root`"]
fn a_deployment_runs_each_route_in_its_own_process_and_uid() {
    let deployment = deployed("uids", &[], &[]);
    let one = DEPLOY_UID_BASE + 1000;
    let two = DEPLOY_UID_BASE + 1001;

    let first = deployed_body(&deployment.get("/one"));
    assert_eq!(first["uid"], one, "{first}");
    assert_eq!(first["gid"], one, "gid == uid, no groups: {first}");
    assert_eq!(first["route"], "one", "{first}");
    assert_eq!(
        first["home"].as_str().map(|path| path.to_owned()),
        Some(format!("/run/blastit/views/{one}")),
        "{first}"
    );
    assert_eq!(first["tmpdir"], first["home"], "{first}");
    assert_eq!(
        first["cwd"], first["home"],
        "its own socket directory: {first}"
    );
    assert_eq!(
        first["blastit"].as_array().map(Vec::len),
        Some(0),
        "no BLASTIT_* survives the rewrite: {first}"
    );
    assert_eq!(first["remote_addr"], "127.0.0.1", "{first}");
    assert!(
        first["remote_port"]
            .as_str()
            .is_some_and(|port| port.parse::<u16>().is_ok_and(|port| port > 0)),
        "the connection's port, as a string: {first}"
    );

    let second = deployed_body(&deployment.get("/two/anything"));
    assert_eq!(second["uid"], two, "{second}");
    assert_eq!(second["route"], "two", "{second}");
    assert_ne!(
        first["pid"], second["pid"],
        "one route, one process: {first} {second}"
    );
    let again = deployed_body(&deployment.get("/one"));
    assert_eq!(
        again["pid"], first["pid"],
        "the same route keeps its process"
    );

    // Both view identities are live processes of init, and both are in the
    // uid's own table — not the harness's.
    for uid in [one, two] {
        assert!(
            deployment.component_uid(uid).is_some(),
            "no live process runs as uid {uid}: {}",
            deployment.stdout_text()
        );
    }

    // §6: the boot says which mode it ran in and, with no preset, that there is
    // none in force — a rootless boot and a root one look identical otherwise.
    let boots = deployment.events("boot");
    assert!(boots.len() >= 2, "stage 0 and config: {boots:?}");
    for boot in &boots {
        assert_eq!(boot["privilege"], "root", "{boot}");
        assert!(boot["preset"].is_null(), "{boot}");
        assert!(
            boot.get("port").is_none(),
            "a boot never carries a port: {boot}"
        );
    }
}

/// §6: a preset is reported by the boot (what it supplied, what the environment
/// overrode) and it decides **which** forwarded client header is believed — the
/// other one is ignored, even when the request sends it.
#[cfg(feature = "python")]
#[test]
#[ignore = "needs uid 0: run `make e2e-root`"]
fn a_deployment_preset_is_reported_and_decides_which_forwarded_header_is_trusted() {
    for (preset, believed, ignored) in [
        ("digitalocean-paas", "DO-Connecting-IP", "X-Forwarded-For"),
        ("compose-traefik", "X-Forwarded-For", "DO-Connecting-IP"),
    ] {
        let deployment = deployed(
            "preset",
            &["--preset", preset],
            &[("BLASTIT_LOG_FORMAT", "json")],
        );
        let boots = deployment.events("boot");
        // The preset is read after stage 0 has announced the privilege, so it is
        // reported by the `config` boot event.
        let boot = boots
            .iter()
            .find(|boot| boot["stage"] == "config")
            .unwrap_or_else(|| panic!("no `config` boot event: {boots:?}"));
        assert_eq!(boot["privilege"], "root", "{boot}");
        assert_eq!(boot["preset"], preset, "{boot}");
        let settings = boot["preset_settings"]
            .as_object()
            .expect("what the preset supplied");
        // The preset supplies four settings; the harness's own `BLASTIT_LOG_FORMAT`
        // wins over one of them, so three are in force and one is listed below.
        assert_eq!(settings.len(), 3, "{preset}: {settings:?}");
        assert!(
            !settings.contains_key("BLASTIT_LOG_FORMAT"),
            "{preset}: an overridden setting is not in force: {settings:?}"
        );
        let overridden = boot["preset_overridden"].as_array().expect("the overrides");
        assert!(
            overridden.iter().any(|name| name == "BLASTIT_LOG_FORMAT"),
            "the harness's own format won over the preset's: {preset}: {overridden:?}"
        );

        let trusted = deployed_body(&deployment.request(
            "GET",
            "/one",
            &[(believed, "198.51.100.7"), (ignored, "203.0.113.9")],
        ));
        assert_eq!(
            trusted["remote_addr"], "198.51.100.7",
            "{preset} believes {believed} and not {ignored}: {trusted}"
        );

        // The untrusted header alone is ignored: the peer's own address wins.
        let untrusted =
            deployed_body(&deployment.request("GET", "/one", &[(ignored, "203.0.113.9")]));
        assert_eq!(
            untrusted["remote_addr"], "127.0.0.1",
            "{preset} must ignore {ignored}: {untrusted}"
        );
    }
}

/// §6: `serve` writes JSON events by default — one line per event, each with
/// `ts`/`level`/`component` — and `BLASTIT_LOG_FORMAT=pretty` renders a
/// forwarded event as the human line instead.
#[cfg(feature = "python")]
#[test]
#[ignore = "needs uid 0: run `make e2e-root`"]
fn a_deployment_writes_json_events_unless_the_format_says_pretty() {
    let json = deployed("format-json", &[], &[]);
    let value = deployed_body(&json.get("/one"));
    assert_eq!(value["uid"], DEPLOY_UID_BASE + 1000, "{value}");
    for line in json.stdout_lines() {
        let event: serde_json::Value = serde_json::from_str(&line)
            .unwrap_or_else(|err| panic!("a serve boot writes JSON: {err}: {line}"));
        assert_eq!(
            event["ts"].as_str().map(str::len),
            Some(24),
            "one timestamp shape: {line}"
        );
        assert!(event["level"].is_string(), "{line}");
        assert!(event["component"].is_string(), "{line}");
        assert!(line.len() <= 2048, "{} bytes: {line}", line.len());
    }
    let names: Vec<String> = json
        .events("boot")
        .iter()
        .filter_map(|event| event["stage"].as_str().map(str::to_owned))
        .collect();
    assert!(names.iter().any(|stage| stage == "preload"), "{names:?}");
    assert!(
        !json.events("ready").is_empty(),
        "the lifecycle reaches `ready`:\n{}",
        json.stdout_text()
    );

    let pretty = deployed("format-pretty", &[], &[("BLASTIT_LOG_FORMAT", "pretty")]);
    deployed_body(&pretty.get("/one"));
    assert!(
        pretty.wait_for_event(" request "),
        "no request line:\n{}",
        pretty.stdout_text()
    );
    let log = pretty.stdout_text();
    let request = log
        .lines()
        .find(|line| line.contains(" request "))
        .expect("the request line");
    assert!(
        !request.starts_with('{') && !request.contains("\"event\":"),
        "one human line, not a JSON object: {request}"
    );
    assert!(
        request.contains("→ "),
        "the route reaches the line: {request}"
    );
    assert!(
        log.lines().filter(|line| line.starts_with('{')).count() <= 2,
        "only stage 0's first lines may be JSON:\n{log}"
    );
}

/// #378: production `blastit` recycles a view whose CPU with no request open
/// passed its cap, so the mode has to reach the scheduler in stage 1. A scheduler
/// that believed it was not production would only warn (`action: "warned"`), and
/// the view would keep burning; this leg boots the real deployment as root and
/// reads what the scheduler really did.
#[cfg(feature = "python")]
#[test]
#[ignore = "needs uid 0: run `make e2e-root`"]
fn a_production_view_that_burns_cpu_with_no_request_is_recycled() {
    let deployment = deployment::Deployment::start(
        "unowned-recycle",
        DEPLOY_UID_BASE,
        "view all regex '.*' {}\n",
        &[("app.py", burn::BURNING_APP)],
        &[
            ("BLASTIT_FQ_MAX_DEBT", "50ms"),
            ("BLASTIT_FQ_DEBT_TTL", "300ms"),
        ],
        &[],
    );
    assert_eq!(deployment.get("/burn").status, 200);
    assert!(
        deployment.wait_for_event("\"event\":\"process.unowned\""),
        "no `process.unowned` event:\n{}",
        deployment.stdout_text()
    );
    let unowned = deployment.events("process.unowned");
    assert_eq!(
        unowned[0]["action"],
        "recycled",
        "a production boot recycles the view; `warned` is what `dev` does: {}",
        deployment.stdout_text()
    );
    assert!(
        deployment.wait_for_event("cpu_without_request"),
        "the view is retired for its unowned CPU:\n{}",
        deployment.stdout_text()
    );
}

// ------------------------------------------ websocket heartbeat, production (Node)
// The three legs of `e2e_node_ws/heartbeat.rs`, on the production deployment: the
// real binary, as root, forks the Node view under its own uid and that view runs the
// heartbeat's `ws.ping()`. The app and the Node discovery are the dev suites' own.

/// The `ws` install the heartbeat app runs on: the `node-ws` fixture's manifest and lock.
#[cfg(all(feature = "python", feature = "node"))]
const WS_PACKAGE: &str =
    include_str!("../../blastit-view-node/tests/fixtures/node-ws/package.json");
/// The lock `npm ci` installs [`WS_PACKAGE`] from.
#[cfg(all(feature = "python", feature = "node"))]
const WS_LOCK: &str =
    include_str!("../../blastit-view-node/tests/fixtures/node-ws/package-lock.json");

/// A production boot of a Node entry under `blastfile`, as root, on the Node at
/// `candidate`, and the version line the legs name. `module` is the entry's name and
/// source, written last so it is never older than the sources `check` reads. The `ws`
/// install is the `node-ws` fixture's own lock. The Node is staged (a root-owned copy)
/// before anything runs it, and that copy is what reports the version: the caller's own
/// binary never runs as uid 0.
#[cfg(all(feature = "python", feature = "node"))]
fn node_deployment(
    tag: &str,
    blastfile: &str,
    module: (&str, &str),
    candidate: &Path,
) -> (deployment::Deployment, String) {
    node_deployment_named(
        tag,
        blastfile,
        module,
        candidate,
        deployment::NodeNamed::Copy,
    )
}

/// [`node_deployment`] with `BLASTIT_NODE` naming the copy as `named` says: the copy
/// itself, or a link to it (`#420`). The version is the staged copy's, as above.
#[cfg(all(feature = "python", feature = "node"))]
fn node_deployment_named(
    tag: &str,
    blastfile: &str,
    module: (&str, &str),
    candidate: &Path,
    named: deployment::NodeNamed,
) -> (deployment::Deployment, String) {
    let deployment = deployment::Deployment::start_node_named(
        tag,
        DEPLOY_UID_BASE,
        blastfile,
        &[
            ("package.json", WS_PACKAGE),
            ("package-lock.json", WS_LOCK),
            module,
        ],
        &[],
        (candidate, named),
    );
    let staged = deployment
        .staged_node()
        .expect("a Node boot stages its node");
    let version = node_boot::probe_node(&staged, "the staged copy").version;
    (deployment, version)
}

/// A production boot of the heartbeat app on the Node at `candidate` (see
/// [`node_deployment`]).
#[cfg(all(feature = "python", feature = "node"))]
fn heartbeat_deployment(tag: &str, candidate: &Path) -> (deployment::Deployment, String) {
    node_deployment(
        tag,
        heartbeat_app::BLASTFILE,
        ("heartbeat.mjs", heartbeat_app::HEARTBEAT),
        candidate,
    )
}

/// The upgrade of `/` on a production Node boot, which must be accepted.
#[cfg(all(feature = "python", feature = "node"))]
fn production_upgrade(deployment: &deployment::Deployment, line: &str) -> ws_wire::Socket {
    ws_wire::open_accepted(deployment.port, "/", &[])
        .unwrap_or_else(|err| panic!("{line}: upgrade /: {err}\n{}", boot_text(deployment)))
}

/// Both streams of a boot, for a failure's message.
#[cfg(all(feature = "python", feature = "node"))]
fn boot_text(deployment: &deployment::Deployment) -> String {
    format!(
        "--- stdout\n{}\n--- stderr\n{}",
        deployment.stdout_text(),
        deployment.stderr_text()
    )
}

/// `ADR-0018` §4, `R7`: in production only root may write the `node` binary. The boot
/// is real, as root, on a root-owned copy of the candidate Node whose mode and group
/// this leg sets. `0755` is admitted for any group, and so is `0775` whose group is
/// root's (gid 0): stage 0 gets past the binary and stops at the missing build, which
/// names `is missing`. `0775` with another group, `0777` and `0757` are refused by name
/// before anything runs. Needs root: the copy's owner and group are root's to set, and
/// an unprivileged process never reaches the production gate.
#[cfg(all(feature = "python", feature = "node"))]
#[test]
#[ignore = "needs uid 0: run `make e2e-root`"]
fn a_production_node_another_uid_can_write_is_refused_by_name_and_a_root_group_is_admitted() {
    require_root(
        "a_production_node_another_uid_can_write_is_refused_by_name_and_a_root_group_is_admitted",
    );
    const NON_ROOT_GROUP: u32 = 4_321;
    let candidates = node_boot::node_candidates();
    let (candidate, _) = candidates
        .first()
        .expect("a Node 22+ to copy: set BLASTIT_NODE to one");
    let staged_node = deployment::StagedNode::new("node-mode", candidate);
    let blastit = deployment::StagedBinary::new("node-mode");
    let cases: [(u32, u32, Option<String>); 6] = [
        (0o755, 0, None),
        (0o755, NON_ROOT_GROUP, None),
        (0o775, 0, None),
        (
            0o775,
            NON_ROOT_GROUP,
            Some(format!(
                "is writable by group {NON_ROOT_GROUP} (mode 775, owned by uid 0). Fix: chmod g-w "
            )),
        ),
        (
            0o777,
            0,
            Some("is other-writable (mode 777, owned by uid 0). Fix: chmod go-w ".to_owned()),
        ),
        (
            0o757,
            0,
            Some("is other-writable (mode 757, owned by uid 0). Fix: chmod go-w ".to_owned()),
        ),
    ];
    for (mode, gid, refused) in cases {
        std::os::unix::fs::chown(staged_node.path(), None, Some(gid)).expect("the copy's group");
        fs::set_permissions(staged_node.path(), fs::Permissions::from_mode(mode))
            .expect("the copy's mode");
        let (code, stdout, stderr) = production_node_boot(
            &blastit.path(),
            &staged_node.path(),
            &format!("node-{mode:o}-{gid}"),
        );
        let refusal = refusal_of(&stdout, &stderr);
        let case = format!("mode {mode:o}, group {gid}");
        match refused {
            Some(needle) => {
                assert_eq!(code, Some(1), "{case}: {refusal}");
                assert!(
                    refusal.contains("the node binary") && refusal.contains(&needle),
                    "{case}: the refusal names the file and the fix: {refusal}"
                );
            }
            None => {
                assert!(
                    !refusal.contains("the node binary"),
                    "{case}: admitted, so the binary is not named: {refusal}"
                );
                assert!(
                    refusal.contains("is missing"),
                    "{case}: the gate went past the binary to the build check: {refusal}"
                );
            }
        }
        assert!(!announced_ready(&stdout), "{case}: {stdout}");
    }

    // An access ACL that grants a uid write. The kernel sets the group class of the mode
    // to the ACL mask, so the root-owned copy reads `0775` with gid 0: the shape the
    // root-group admission would take. It is refused by name, and admitted once the
    // attribute is removed (`setfacl -b`).
    std::os::unix::fs::chown(staged_node.path(), None, Some(0)).expect("the copy's group");
    fs::set_permissions(staged_node.path(), fs::Permissions::from_mode(0o755))
        .expect("the copy's mode");
    rustix::fs::setxattr(
        staged_node.path(),
        ACCESS_ACL,
        &access_acl_naming(NON_ROOT_GROUP),
        rustix::fs::XattrFlags::empty(),
    )
    .expect("an access ACL on the copy");
    let (code, stdout, stderr) =
        production_node_boot(&blastit.path(), &staged_node.path(), "node-acl");
    let refusal = refusal_of(&stdout, &stderr);
    assert_eq!(code, Some(1), "{refusal}");
    assert!(
        refusal.contains("the node binary")
            && refusal.contains("has an access ACL that can grant write; run setfacl -b"),
        "the ACL refusal names the file and the fix: {refusal}"
    );
    rustix::fs::removexattr(staged_node.path(), ACCESS_ACL).expect("setfacl -b on the copy");
    let (_, stdout, stderr) =
        production_node_boot(&blastit.path(), &staged_node.path(), "node-acl-removed");
    let refusal = refusal_of(&stdout, &stderr);
    assert!(
        !refusal.contains("the node binary"),
        "without the ACL the binary is admitted: {refusal}"
    );
    assert!(
        refusal.contains("is missing"),
        "the gate went past the binary to the build check: {refusal}"
    );
}

/// `#420`: a production boot that names `node` through a link to a root-owned copy
/// admits it, and the view serves. The link is root's, and so is the file it names.
#[cfg(all(feature = "python", feature = "node"))]
#[test]
#[ignore = "needs uid 0: run `make e2e-root`"]
fn a_production_node_reached_through_a_root_owned_link_is_admitted_and_serves() {
    require_root("a_production_node_reached_through_a_root_owned_link_is_admitted_and_serves");
    for (candidate, _) in node_boot::node_candidates() {
        let (deployment, version) = node_deployment_named(
            "link-admitted",
            PLAIN_BLASTFILE,
            ("plain.mjs", WS_PLAIN),
            &candidate,
            deployment::NodeNamed::Link(None),
        );
        let line = version.as_str();
        let answer = deployment.get("/");
        assert_eq!(
            answer.status,
            200,
            "{line}: GET / through a root-owned link\n{}",
            boot_text(&deployment)
        );
        assert_eq!(
            answer.body,
            "plain",
            "{line}: the view serves through the link\n{}",
            boot_text(&deployment)
        );
    }
}

/// `#420`: a link to a root-owned copy that another uid owns (`chown -h`) is refused
/// before anything runs. The refusal names the link and its owner, and nothing is
/// announced ready.
#[cfg(all(feature = "python", feature = "node"))]
#[test]
#[ignore = "needs uid 0: run `make e2e-root`"]
fn a_production_node_link_another_uid_owns_is_refused_naming_the_link_and_its_owner() {
    require_root(
        "a_production_node_link_another_uid_owns_is_refused_naming_the_link_and_its_owner",
    );
    const FOREIGN_UID: u32 = 65_534;
    let candidates = node_boot::node_candidates();
    let (candidate, _) = candidates
        .first()
        .expect("a Node 22+ to copy: set BLASTIT_NODE to one");
    let staged_node = deployment::StagedNode::new("node-link-owner", candidate);
    let link = staged_node.link(Some(FOREIGN_UID));
    let blastit = deployment::StagedBinary::new("node-link-owner");
    let (code, stdout, stderr) = production_node_boot(&blastit.path(), &link, "node-link-owner");
    let refusal = refusal_of(&stdout, &stderr);
    assert_eq!(code, Some(1), "{refusal}");
    let link_text = link.display();
    assert!(
        refusal.contains("the node binary")
            && refusal.contains(&format!(
                "{link_text} is a symbolic link owned by uid {FOREIGN_UID}; only root or \
                 init's uid (0) may own it. Fix: chown -h root {link_text}."
            )),
        "the refusal names the link, its owner and the fix: {refusal}"
    );
    assert!(!announced_ready(&stdout), "{stdout}");
}

/// `#420`: a root-owned link to a copy another uid can write is refused, and the
/// refusal says the file was reached through that link, so the operator knows which
/// path to fix.
#[cfg(all(feature = "python", feature = "node"))]
#[test]
#[ignore = "needs uid 0: run `make e2e-root`"]
fn a_production_node_reached_through_a_link_names_the_link_in_its_refusal() {
    require_root("a_production_node_reached_through_a_link_names_the_link_in_its_refusal");
    let candidates = node_boot::node_candidates();
    let (candidate, _) = candidates
        .first()
        .expect("a Node 22+ to copy: set BLASTIT_NODE to one");
    let staged_node = deployment::StagedNode::new("node-link-via", candidate);
    fs::set_permissions(staged_node.path(), fs::Permissions::from_mode(0o757))
        .expect("the copy's mode");
    let link = staged_node.link(None);
    let blastit = deployment::StagedBinary::new("node-link-via");
    let (code, stdout, stderr) = production_node_boot(&blastit.path(), &link, "node-link-via");
    let refusal = refusal_of(&stdout, &stderr);
    assert_eq!(code, Some(1), "{refusal}");
    // The refusal names the real file it judged (canonical), owned by root: this leg is root.
    let real = fs::canonicalize(staged_node.path()).expect("the staged node's real path");
    assert!(
        refusal.contains(&format!("reached via {}", link.display()))
            && refusal.contains(&format!(
                "is other-writable (mode 757, owned by uid 0). Fix: chmod go-w {}.",
                real.display()
            )),
        "the refusal names the file, the link it was reached through, and the fix: {refusal}"
    );
}

/// The production boot the node-binary legs make: the staged `blastit` under
/// `BLASTIT_NODE=node`, in a fresh root-owned fixture whose Blastfile declares one Node
/// entry that is not built. Stage 0 judges the binary before anything else can refuse.
#[cfg(all(feature = "python", feature = "node"))]
fn production_node_boot(blastit: &Path, node: &Path, tag: &str) -> (Option<i32>, String, String) {
    const BLASTFILE: &str =
        "entrypoint node \"dist/server/handler.mjs\"\n\nview page GET \"/*\" {}\n";
    let dir = fixture_in(&deployment::fixture_root(), tag, BLASTFILE);
    let manifest = dir.path().join("Blastfile").to_string_lossy().into_owned();
    let node = node.to_string_lossy().into_owned();
    let uid_base = DEPLOY_UID_BASE.to_string();
    run_bounded(
        blastit,
        dir.path(),
        &[],
        &[
            ("BLASTIT_NODE", node.as_str()),
            ("BLASTIT_MANIFEST", manifest.as_str()),
            ("BLASTIT_UID_BASE", uid_base.as_str()),
            ("BLASTIT_LOG_FORMAT", "json"),
        ],
        BOOT,
    )
}

/// The `posix_acl_xattr` value `setfacl -m u:<uid>:rwx` stores: version 2, then the
/// owner, the named user, the group, the mask and the other entry in kernel order.
#[cfg(all(feature = "python", feature = "node"))]
fn access_acl_naming(uid: u32) -> Vec<u8> {
    const UNDEFINED: u32 = u32::MAX;
    fn entry(tag: u16, perm: u16, id: u32) -> Vec<u8> {
        let mut bytes = tag.to_le_bytes().to_vec();
        bytes.extend(perm.to_le_bytes());
        bytes.extend(id.to_le_bytes());
        bytes
    }
    let mut value = 2_u32.to_le_bytes().to_vec();
    value.extend(entry(0x01, 6, UNDEFINED));
    value.extend(entry(0x02, 7, uid));
    value.extend(entry(0x04, 4, UNDEFINED));
    value.extend(entry(0x10, 7, UNDEFINED));
    value.extend(entry(0x20, 4, UNDEFINED));
    value
}

/// The heartbeat keeps a client that answers its pings: in production, the view stays
/// connected past several intervals, and the socket still serves afterwards.
#[cfg(all(feature = "python", feature = "node"))]
#[test]
#[ignore = "needs uid 0: run `make e2e-root`"]
fn a_production_ws_heartbeat_keeps_a_client_that_answers_its_pings() {
    require_root("a_production_ws_heartbeat_keeps_a_client_that_answers_its_pings");
    for (candidate, _) in node_boot::node_candidates() {
        let (deployment, version) = heartbeat_deployment("heartbeat-answers", &candidate);
        let line = version.as_str();
        let mut socket = production_upgrade(&deployment, line);
        socket
            .answer_pings_for(Duration::from_millis(2500))
            .unwrap_or_else(|err| {
                panic!(
                    "{line}: the answering client was closed while its pings were answered: \
                     {err}\n{}",
                    boot_text(&deployment)
                )
            });
        socket
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        socket.send_text("still here").unwrap();
        assert_eq!(
            socket.next_answering().unwrap(),
            ws_wire::Msg::Text("still here".into()),
            "{line}: the connection still serves after its pings\n{}",
            boot_text(&deployment)
        );
    }
}

/// A client that stops answering is closed `1001` by the production heartbeat, and the
/// server shuts the TCP connection once its 5 s close wait is over.
#[cfg(all(feature = "python", feature = "node"))]
#[test]
#[ignore = "needs uid 0: run `make e2e-root`"]
fn a_production_ws_heartbeat_closes_a_silent_client_with_1001() {
    require_root("a_production_ws_heartbeat_closes_a_silent_client_with_1001");
    for (candidate, _) in node_boot::node_candidates() {
        let (deployment, version) = heartbeat_deployment("heartbeat-silent", &candidate);
        let line = version.as_str();
        let mut socket = production_upgrade(&deployment, line);
        socket
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        // `next` answers no ping: the heartbeat finds no pong and terminates.
        let code = match socket.next() {
            Ok(ws_wire::Msg::Close(code, _)) => code,
            other => panic!(
                "{line}: expected the heartbeat's close, got {other:?}\n{}",
                boot_text(&deployment)
            ),
        };
        assert_eq!(
            code,
            1001,
            "{line}: a missed pong closes 1001 (going away)\n{}",
            boot_text(&deployment)
        );
        let closed = Instant::now();
        socket
            .wait_for_eof(Duration::from_secs(12))
            .unwrap_or_else(|err| panic!("{line}: {err}\n{}", boot_text(&deployment)));
        let waited = closed.elapsed();
        assert!(
            waited >= Duration::from_secs(3) && waited < Duration::from_secs(10),
            "{line}: the connection closed after {waited:?}, not after the 5 s close wait\n{}",
            boot_text(&deployment)
        );
    }
}

/// An oversize ping from the production app is a fault: the client is closed `1011`,
/// the view is recycled, and the next connection is served.
#[cfg(all(feature = "python", feature = "node"))]
#[test]
#[ignore = "needs uid 0: run `make e2e-root`"]
fn a_production_ws_oversize_ping_closes_1011_and_the_view_is_recycled() {
    require_root("a_production_ws_oversize_ping_closes_1011_and_the_view_is_recycled");
    for (candidate, _) in node_boot::node_candidates() {
        let (deployment, version) = heartbeat_deployment("heartbeat-oversize", &candidate);
        let line = version.as_str();
        let mut socket = production_upgrade(&deployment, line);
        socket
            .set_read_timeout(Some(Duration::from_secs(15)))
            .unwrap();
        socket.send_text("boom").unwrap();
        match socket.next_answering() {
            Ok(ws_wire::Msg::Close(1011, _)) => {}
            other => panic!(
                "{line}: an oversize ping: expected a 1011 close, got {other:?}\n{}",
                boot_text(&deployment)
            ),
        }
        // The view is recycled: a fresh connection is served.
        let mut fresh = production_upgrade(&deployment, line);
        fresh
            .set_read_timeout(Some(Duration::from_secs(15)))
            .unwrap();
        fresh.send_text("again").unwrap();
        assert_eq!(
            fresh.next_answering().unwrap(),
            ws_wire::Msg::Text("again".into()),
            "{line}: the next connection is served\n{}",
            boot_text(&deployment)
        );
    }
}

// ------------------------------------- websocket echo, refusals and SIGTERM, production
// The dev suites' websocket legs (`e2e_node_ws/{echo,refusals,sigterm}.rs`) on the
// production deployment: the real binary, as root, forks each Node view under its own
// uid. Each Node leg runs on every candidate the heartbeat legs use.

/// The `ws` echo the production legs serve: the `node-ws` fixture, read from disk so the
/// dev suite and this leg run the same bytes.
#[cfg(all(feature = "python", feature = "node"))]
const WS_ECHO: &str = include_str!("../../blastit-view-node/tests/fixtures/node-ws/ws-echo.mjs");
/// The `node-ws` Node route with no `upgrade` export.
#[cfg(all(feature = "python", feature = "node"))]
const WS_PLAIN: &str = include_str!("../../blastit-view-node/tests/fixtures/node-ws/plain.mjs");
/// The echo's Blastfile: its one entry serves every path.
#[cfg(all(feature = "python", feature = "node"))]
const ECHO_BLASTFILE: &str =
    "app \"echo\"\n\nentrypoint node \"ws-echo.mjs\"\n\nview site \"/*\" {}\n";
/// The refusal's Blastfile: a Node entry with no `upgrade` export.
#[cfg(all(feature = "python", feature = "node"))]
const PLAIN_BLASTFILE: &str =
    "app \"plain\"\n\nentrypoint node \"plain.mjs\"\n\nview site \"/*\" {}\n";
/// A WSGI view for the upgrade refusal: the callable comes from `BLASTIT_APP`, as
/// `TWO_VIEWS` does for a deployment.
#[cfg(all(feature = "python", feature = "node"))]
const WSGI_APP: &str = r#"def application(environ, start_response):
    start_response("200 OK", [("Content-Type", "text/plain")])
    return [b"wsgi"]
"#;
/// The WSGI leg's Blastfile.
#[cfg(all(feature = "python", feature = "node"))]
const WSGI_BLASTFILE: &str = "view site \"/*\" {}\n";

/// The echo: text and binary both ways over a production upgrade, and the app received
/// each kind (the `ws` echo, the dev suite's fixture, on the real binary as root).
#[cfg(all(feature = "python", feature = "node"))]
#[test]
#[ignore = "needs uid 0: run `make e2e-root`"]
fn a_production_ws_echo_answers_text_and_binary_and_the_app_sees_both() {
    require_root("a_production_ws_echo_answers_text_and_binary_and_the_app_sees_both");
    for (candidate, _) in node_boot::node_candidates() {
        let (deployment, version) =
            node_deployment("echo", ECHO_BLASTFILE, ("ws-echo.mjs", WS_ECHO), &candidate);
        let line = version.as_str();
        let mut socket = production_upgrade(&deployment, line);
        socket
            .set_read_timeout(Some(Duration::from_secs(15)))
            .unwrap();
        socket.send_text("hello").unwrap();
        assert_eq!(
            socket.next_answering().unwrap(),
            ws_wire::Msg::Text("hello".into()),
            "{line}: the text message echoes\n{}",
            boot_text(&deployment)
        );
        let bytes: Vec<u8> = (0..=255).collect();
        socket.send_binary(&bytes).unwrap();
        assert_eq!(
            socket.next_answering().unwrap(),
            ws_wire::Msg::Binary(bytes),
            "{line}: the binary message echoes\n{}",
            boot_text(&deployment)
        );
        let received = deployment.get("/received");
        assert_eq!(
            received.status,
            200,
            "{line}: GET /received, raw body {:?}\n{}",
            received.body,
            boot_text(&deployment)
        );
        let counted: serde_json::Value =
            serde_json::from_str(&received.body).unwrap_or_else(|err| {
                panic!(
                    "{line}: /received is not JSON ({err}); raw body {:?}\n{}",
                    received.body,
                    boot_text(&deployment)
                )
            });
        assert_eq!(
            counted,
            serde_json::json!(["text", "binary"]),
            "{line}: the app received text and binary; raw body {:?}\n{}",
            received.body,
            boot_text(&deployment)
        );
    }
}

/// A Node module with no `upgrade` export is refused the websocket `403`, and the view
/// keeps serving: the refusal leaves nothing behind (ADR-0018 point 8).
#[cfg(all(feature = "python", feature = "node"))]
#[test]
#[ignore = "needs uid 0: run `make e2e-root`"]
fn a_production_node_without_an_upgrade_export_refuses_the_websocket_403_and_keeps_serving() {
    require_root(
        "a_production_node_without_an_upgrade_export_refuses_the_websocket_403_and_keeps_serving",
    );
    for (candidate, _) in node_boot::node_candidates() {
        let (deployment, version) = node_deployment(
            "refuse-node",
            PLAIN_BLASTFILE,
            ("plain.mjs", WS_PLAIN),
            &candidate,
        );
        let line = version.as_str();
        let (answer, socket) = ws_wire::upgrade(deployment.port, "/", &[])
            .unwrap_or_else(|err| panic!("{line}: upgrade /: {err}\n{}", boot_text(&deployment)));
        assert!(
            socket.is_none(),
            "{line}: a refused upgrade opens no socket"
        );
        assert_eq!(
            answer.status,
            403,
            "{line}: no upgrade export is 403:\n{}\n{}",
            answer.head,
            boot_text(&deployment)
        );
        // The view's refusal line. A production view's stderr reaches stdout as an
        // `app.output` event (seen in a production boot's stdout), so the wait is on stdout
        // and on the line itself, as the dev leg's `await_log` is.
        assert!(
            deployment.wait_for_event("so this websocket is refused with 403"),
            "{line}: the boot never logged the 403 refusal:\n{}",
            boot_text(&deployment)
        );
        assert_eq!(
            deployment.get("/").body,
            "plain",
            "{line}: the view keeps serving\n{}",
            boot_text(&deployment)
        );
    }
}

/// A WSGI view answers an upgrade `501`, and keeps serving: no runtime but Node takes a
/// websocket. Runs as root on the production discovery's own interpreter, never a SKIP.
#[cfg(all(feature = "python", feature = "node"))]
#[test]
#[ignore = "needs uid 0: run `make e2e-root`"]
fn a_production_wsgi_view_answers_an_upgrade_501_and_keeps_serving() {
    require_root("a_production_wsgi_view_answers_an_upgrade_501_and_keeps_serving");
    // The interpreter is the production discovery's own pick, as every root WSGI leg
    // (`deployed`) takes it: no `BLASTIT_PYTHON`, so the leg never depends on a lookup.
    let deployment = deployment::Deployment::start(
        "wsgi-upgrade",
        DEPLOY_UID_BASE,
        WSGI_BLASTFILE,
        &[("app.py", WSGI_APP)],
        &[],
        &[],
    );
    let (answer, socket) = ws_wire::upgrade(deployment.port, "/", &[])
        .unwrap_or_else(|err| panic!("upgrade /: {err}\n{}", boot_text(&deployment)));
    assert!(socket.is_none(), "a refused upgrade opens no socket");
    assert_eq!(
        answer.status,
        501,
        "a WSGI view has no websockets:\n{}\n{}",
        answer.head,
        boot_text(&deployment)
    );
    assert_eq!(
        deployment.get("/").body,
        "wsgi",
        "the view keeps serving\n{}",
        boot_text(&deployment)
    );
}

/// `SIGTERM` to a production boot with a websocket open: the client is closed `1001`,
/// it answers the close, and the boot exits `0` (ADR-0018 point 8, as the dev leg does).
#[cfg(all(feature = "python", feature = "node"))]
#[test]
#[ignore = "needs uid 0: run `make e2e-root`"]
fn a_production_ws_open_socket_closes_1001_on_sigterm_and_the_boot_exits_0() {
    require_root("a_production_ws_open_socket_closes_1001_on_sigterm_and_the_boot_exits_0");
    for (candidate, _) in node_boot::node_candidates() {
        let (mut deployment, version) = node_deployment(
            "sigterm",
            ECHO_BLASTFILE,
            ("ws-echo.mjs", WS_ECHO),
            &candidate,
        );
        let line = version.as_str();
        let mut socket = production_upgrade(&deployment, line);
        socket
            .set_read_timeout(Some(Duration::from_secs(15)))
            .unwrap();
        deployment.sigterm();
        match socket.next_answering() {
            Ok(ws_wire::Msg::Close(1001, _)) => {}
            other => panic!(
                "{line}: after SIGTERM the open socket must close 1001 (going away), got {other:?}\n{}",
                boot_text(&deployment)
            ),
        }
        socket
            .send(ws_wire::OP_CLOSE, &1001_u16.to_be_bytes())
            .unwrap_or_else(|err| {
                panic!(
                    "{line}: answer the close: {err}\n{}",
                    boot_text(&deployment)
                )
            });
        let waited = child::wait_or_kill(&mut deployment.child, Duration::from_secs(30));
        deployment.drain_readers();
        let status = waited.unwrap_or_else(|| {
            panic!(
                "{line}: the production boot did not exit within 30s\n{}",
                boot_text(&deployment)
            )
        });
        assert!(
            status.success(),
            "{line}: the production boot exits 0 after a drain, got {status}\n{}",
            boot_text(&deployment)
        );
    }
}

// ------------------------------------------------------------------- PHP

/// `ADR-0010` §2: a PHP file is its own executor and needs no `BLASTIT_APP`.
#[cfg(feature = "php")]
const PHP_MANIFEST: &str = "\
entrypoint php \"public/index.php\"

view app regex '.*' {}
";

/// The script every PHP fixture serves.
#[cfg(feature = "php")]
const NORMAL_PHP: &str = "\
<?php
header('Content-Type: text/plain');
echo \"blastit-php-ok\\n\";
";

/// A `libphp` stub: an NTS build exports `executor_globals` and `php_version`;
/// `BT_ZTS` adds the one symbol a thread-safe build must be refused for.
#[cfg(feature = "php")]
const LIBPHP_STUB_C: &str = r#"
#include <fcntl.h>
#include <stdio.h>
#include <unistd.h>

__attribute__((constructor)) static void bt_libphp_canary(void)
{
    int fd = open(BT_CANARY, O_WRONLY | O_CREAT | O_APPEND, 0600);
    if (fd >= 0) {
        char line[96];
        int n = snprintf(line, sizeof line, "libphp pid=%d ppid=%d\n", (int)getpid(), (int)getppid());
        if (n > 0) { ssize_t ignored = write(fd, line, (size_t)n); (void)ignored; }
        close(fd);
    }
}

int executor_globals = 0;
#ifdef BT_ZTS
int tsrm_startup(void) { return 0; }
#endif
const char *php_version(void) { return BT_VERSION; }
"#;

/// A shim: the five symbols a worker resolves, with `BT_MINOR` the ABI minor it
/// reports, so a mismatch is `BT_MINOR` disagreeing with `php_version()`.
#[cfg(feature = "php")]
const SHIM_STUB_C: &str = r#"
#include <fcntl.h>
#include <stdio.h>
#include <unistd.h>

__attribute__((constructor)) static void bt_shim_canary(void)
{
    int fd = open(BT_CANARY, O_WRONLY | O_CREAT | O_APPEND, 0600);
    if (fd >= 0) {
        char line[96];
        int n = snprintf(line, sizeof line, "shim pid=%d ppid=%d\n", (int)getpid(), (int)getppid());
        if (n > 0) { ssize_t ignored = write(fd, line, (size_t)n); (void)ignored; }
        close(fd);
    }
}

unsigned blastit_php_abi_version(void) { return 1u; }
unsigned blastit_php_minor(void) { return BT_MINOR; }
int blastit_php_worker_init(const void *config) { (void)config; return 0; }
int blastit_php_request(const void *request, const void *sink, void *out)
{
    (void)request; (void)sink; (void)out;
    return -1;
}
void blastit_php_worker_shutdown(void) {}
"#;

/// A shim that reports its containment and then never returns, so the stage-1
/// probe's `BLASTIT_PROBE_TIMEOUT_MS` is the only way past it.
#[cfg(feature = "php")]
const HANG_SHIM_STUB_C: &str = r#"
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>

static void bt_note(const char *line)
{
    int fd = open(BT_SHAPE, O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC, 0600);
    if (fd >= 0) {
        ssize_t ignored = write(fd, line, strlen(line));
        (void)ignored;
        close(fd);
    }
}

unsigned blastit_php_abi_version(void) { return 1u; }
unsigned blastit_php_minor(void) { return 804; }

int blastit_php_worker_init(const void *config)
{
    (void)config;
    int inet = socket(AF_INET, SOCK_STREAM, 0);
    int refused = inet < 0 ? errno : 0;
    if (inet >= 0) { close(inet); }
    char line[192];
    int n = snprintf(line, sizeof line,
                     "probe pid=%d ppid=%d pgid=%d uid=%d euid=%d inet=%d\n",
                     (int)getpid(), (int)getppid(), (int)getpgid(0),
                     (int)getuid(), (int)geteuid(), refused);
    if (n > 0) { bt_note(line); }
    for (;;) { pause(); }
}

int blastit_php_request(const void *request, const void *sink, void *out)
{
    (void)request; (void)sink; (void)out;
    return -1;
}
void blastit_php_worker_shutdown(void) {}
"#;

/// The `cc` on `PATH`, or a panic naming the package that provides one: these
/// legs compile a libphp stub, and a missing compiler is a host fact to install.
#[cfg(feature = "php")]
fn compiler() -> PathBuf {
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
        .map(|dir| dir.join("cc"))
        .find(|path| path.is_file())
        .unwrap_or_else(|| {
            panic!(
                "these PHP legs compile a libphp stub with `cc`, and no `cc` is on PATH: install \
                 a C compiler (Debian/Ubuntu: `apt install build-essential`; Alpine: `apk add build-base`)"
            )
        })
}

/// Compiles `source` into `dir/<file_name>` with `-D` defines; panics on a
/// compiler error because the stub is the fixture.
#[cfg(feature = "php")]
fn compile(dir: &Path, file_name: &str, text: &str, defines: &[(&str, String)]) -> PathBuf {
    let cc = compiler();
    let source = dir.join(format!("{file_name}.c"));
    let out = dir.join(file_name);
    fs::write(&source, text).expect("writing the stub source");
    let mut command = Command::new(cc);
    command
        .args(["-shared", "-fPIC", "-o"])
        .arg(&out)
        .arg(&source);
    for (key, value) in defines {
        command.arg(format!("-D{key}={value}"));
    }
    let status = command.status().expect("running the compiler");
    assert!(status.success(), "compiling {file_name} failed: {status}");
    out
}

/// A `-D` string literal.
#[cfg(feature = "php")]
fn quote(value: &str) -> String {
    format!("\"{value}\"")
}

/// The canary lines a stub wrote, as `(tag, pid, ppid)`.
#[cfg(feature = "php")]
fn canaries(path: &Path) -> Vec<(String, u32, u32)> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let tag = fields.next()?.to_owned();
            let pid = fields.next()?.strip_prefix("pid=")?.parse().ok()?;
            let ppid = fields.next()?.strip_prefix("ppid=")?.parse().ok()?;
            Some((tag, pid, ppid))
        })
        .collect()
}

/// `<route>: ...` — the route and `entry` every PHP refusal names.
#[cfg(feature = "php")]
fn assert_php_refusal(text: &str, what: &str) {
    assert!(
        text.contains("route \"app\""),
        "{what}: the route is named: {text}"
    );
    assert!(
        text.contains("entrypoint php \"public/index.php\""),
        "{what}: the entry is named: {text}"
    );
}

/// One backend, one sentence: a refusal never names a transport Blastit deleted.
#[cfg(feature = "php")]
fn assert_no_fallback(text: &str, what: &str) {
    let lower = text.to_ascii_lowercase();
    for banned in ["php-fpm", "fastcgi", "php-cgi"] {
        assert!(
            !lower.contains(banned),
            "{what}: the refusal names a fallback recipe ({banned}): {text}"
        );
    }
}

/// A PHP boot that must refuse at **stage 0** (raw text on fd 2, nothing on
/// stdout) with the package sentence.
#[cfg(feature = "php")]
fn assert_stage0_refusal(code: Option<i32>, stdout: &str, stderr: &str, what: &str) {
    assert_eq!(code, Some(1), "{what}: stdout={stdout:?} stderr={stderr:?}");
    assert_eq!(
        stdout, "",
        "{what}: a stage-0 refusal writes nothing on stdout"
    );
    assert_php_refusal(stderr, what);
    assert!(
        stderr.contains(PACKAGES) && stderr.contains("BLASTIT_LIBPHP"),
        "{what}: the package and the override are the fix: {stderr}"
    );
    assert_no_fallback(stderr, what);
}

/// §6/`ADR-0010` §3: a `BLASTIT_LIBPHP` that is not a shared object is refused
/// from its bytes, and the sentence names the package that provides one.
#[cfg(feature = "php")]
#[test]
fn a_libphp_that_is_not_a_shared_object_names_the_package() {
    let dir = fixture("php-not-elf", PHP_MANIFEST);
    dir.write("public/index.php", NORMAL_PHP);
    let text = dir.write("libphp8.4.so", "this is not an ELF shared object");
    let (code, stdout, stderr) = run_dev(
        dir.path(),
        &[("BLASTIT_LIBPHP", &text.to_string_lossy())],
        BOOT,
    );
    assert_stage0_refusal(code, &stdout, &stderr, "not an ELF object");
    assert!(
        stderr.contains("is not an ELF shared object")
            && stderr.contains(&text.display().to_string()),
        "the refusal says what the file is, and names it: {stderr}"
    );
}

/// §6/`ADR-0010` §3: a ZTS build is refused from `.dynsym` alone — the stub is
/// loadable, so the empty canary is the zero-`dlopen` proof.
#[cfg(feature = "php")]
#[test]
fn a_zts_libphp_is_refused_from_dynsym_without_a_dlopen() {
    let dir = fixture("php-zts", PHP_MANIFEST);
    dir.write("public/index.php", NORMAL_PHP);
    let canary = dir.path().join("zts.canary");
    let source = format!(
        "#define BT_CANARY {}\n#define BT_VERSION {}\n{}",
        quote(&canary.display().to_string()),
        quote("8.4.27"),
        LIBPHP_STUB_C
    );
    let libphp = compile(
        dir.path(),
        "libphp8.4.so",
        &source,
        &[("BT_ZTS", "1".to_string())],
    );
    let (code, stdout, stderr) = run_dev(
        dir.path(),
        &[("BLASTIT_LIBPHP", &libphp.to_string_lossy())],
        BOOT,
    );
    assert_stage0_refusal(code, &stdout, &stderr, "ZTS libphp");
    assert!(
        stderr.contains("is a ZTS (thread-safe) libphp"),
        "the refusal names the ABI and the fix: {stderr}"
    );
    assert!(
        canaries(&canary).is_empty(),
        "stage 0 loaded the object it refused: {:?}",
        canaries(&canary)
    );
}

/// §6/`ADR-0010` §4.1: a minor this build ships no shim for is refused with the
/// support sentence naming 8.3–8.6 — not with a missing-symbol story.
#[cfg(feature = "php")]
#[test]
fn an_unsupported_php_minor_names_the_supported_set() {
    let dir = fixture("php-minor", PHP_MANIFEST);
    dir.write("public/index.php", NORMAL_PHP);
    let canary = dir.path().join("libphp82.canary");
    let source = format!(
        "#define BT_CANARY {}\n#define BT_VERSION {}\n{}",
        quote(&canary.display().to_string()),
        quote("8.2.29"),
        LIBPHP_STUB_C
    );
    let libphp = compile(dir.path(), "libphp8.2.so", &source, &[]);
    let (code, stdout, stderr) = run_dev(
        dir.path(),
        &[("BLASTIT_LIBPHP", &libphp.to_string_lossy())],
        BOOT,
    );
    assert_eq!(code, Some(1), "stdout={stdout:?} stderr={stderr:?}");
    assert_eq!(stdout, "", "a stage-0 refusal writes nothing on stdout");
    assert_php_refusal(&stderr, "unsupported minor");
    assert!(
        stderr.contains("PHP 8.2 is not supported — Blastit supports PHP 8.3, 8.4, 8.5 and 8.6"),
        "the refusal is the support sentence: {stderr}"
    );
    assert!(
        !stderr.contains("the loader cannot bind `php_version`"),
        "an unsupported minor is not a missing symbol: {stderr}"
    );
    assert!(
        !stderr.to_ascii_lowercase().contains("php-fpm"),
        "the refusal names no fallback: {stderr}"
    );
}

/// §6/`ADR-0010` §3: a shim built for another minor refuses the boot **before**
/// the listener binds; the load happens only below the fork.
#[cfg(feature = "php")]
#[test]
fn a_shim_for_another_minor_refuses_before_the_listener() {
    let dir = fixture("php-shim", PHP_MANIFEST);
    dir.write("public/index.php", NORMAL_PHP);
    let libphp_canary = dir.path().join("libphp.canary");
    let shim_canary = dir.path().join("shim.canary");
    let libphp_source = format!(
        "#define BT_CANARY {}\n#define BT_VERSION {}\n{}",
        quote(&libphp_canary.display().to_string()),
        quote("8.4.27"),
        LIBPHP_STUB_C
    );
    let shim_source = format!(
        "#define BT_CANARY {}\n{}",
        quote(&shim_canary.display().to_string()),
        SHIM_STUB_C
    );
    let libphp = compile(dir.path(), "libphp8.4.so", &libphp_source, &[]);
    let shim = compile(
        dir.path(),
        &php_host::shim_name(84),
        &shim_source,
        &[("BT_MINOR", "803".to_string())],
    );
    assert_eq!(shim.file_name().unwrap(), php_host::shim_name(84).as_str());

    let mut boot = Boot::start(
        dir.path(),
        &[
            ("BLASTIT_LIBPHP", &libphp.to_string_lossy()),
            ("BLASTIT_PHP_SHIM_DIR", &dir.path().to_string_lossy()),
        ],
    );
    let init = boot.pid();
    let code = boot
        .await_boot()
        .expect("a shim of another minor must refuse the boot, not serve a route");
    boot.stop();
    let all = boot.all_text();
    assert_eq!(
        code,
        Some(1),
        "stdout={}\nstderr={}",
        boot.stdout_text(),
        boot.stderr_text()
    );
    let refusal = boot.refusal();
    assert_php_refusal(&refusal, "shim minor");
    assert_no_fallback(&refusal, "shim minor");
    for expected in [
        "the shim is built for PHP 8.3 but the host's libphp reports 8.4.27",
        "libblastit_php83",
        "(PHP 8.4, ",
    ] {
        assert!(
            all.contains(expected),
            "the refusal names `{expected}`: {all}"
        );
    }
    assert_never_served(&mut boot, "shim minor");
    let writers: Vec<(String, u32, u32)> = canaries(&libphp_canary)
        .into_iter()
        .chain(canaries(&shim_canary))
        .collect();
    assert!(
        !writers.is_empty(),
        "no stub was loaded at all, so nothing proves the load happened in a view: {all}"
    );
    for (tag, pid, ppid) in &writers {
        assert_ne!(*pid, init, "{tag} was mapped by the boot itself: {all}");
        assert_eq!(
            *ppid, init,
            "{tag} was mapped by pid {pid}, whose parent is {ppid}, not the boot ({init}): {all}"
        );
    }
}

/// §6/`ADR-0010` §3: `BLASTIT_LIBPHP` must be absolute, or the library the boot
/// inspected and the one a worker loads could differ.
#[cfg(feature = "php")]
#[test]
fn a_relative_blastit_libphp_is_refused() {
    let dir = fixture("php-relative", PHP_MANIFEST);
    dir.write("public/index.php", NORMAL_PHP);
    dir.write("libphp8.4.so", "not an ELF object");
    let (code, stdout, stderr) = run_dev(dir.path(), &[("BLASTIT_LIBPHP", "./libphp8.4.so")], BOOT);
    assert_eq!(code, Some(1), "stdout={stdout:?} stderr={stderr:?}");
    assert_eq!(stdout, "", "a stage-0 refusal writes nothing on stdout");
    assert!(
        stderr.contains("BLASTIT_LIBPHP") && stderr.contains("must be an absolute path"),
        "the refusal names the variable and the rule: {stderr}"
    );
    assert!(
        stderr.contains("libphp.so"),
        "and what the path must point at: {stderr}"
    );
}

/// One `blastit --stage=1` boot of the PHP fixture in `dir`, as the stage-0
/// document would have driven it.
#[cfg(feature = "php")]
struct PhpStageOne {
    /// Stage 1's pid: the probe child's parent.
    pid: u32,
    code: Option<i32>,
    stdout: String,
    stderr: String,
    elapsed: Duration,
}

#[cfg(feature = "php")]
impl PhpStageOne {
    fn all(&self) -> String {
        format!("{}\n{}", self.stdout, self.stderr)
    }
}

/// Runs `blastit --stage=1 --config-fd=N --dev-root=…` over a hand-built
/// configuration document for the fixture in `dir` (`libphp8.4.so` and the
/// 8.4 shim already compiled there), bounded by `bound`.
///
/// The probe's clock limit travels in the document as `probe_timeout_ms`, the
/// member stage 0 writes from `BLASTIT_PROBE_TIMEOUT_MS`, so a hand-built document
/// is the way to read the probe child's pid (the boot's own process).
#[cfg(feature = "php")]
fn php_stage_one(dir: &Path, limit_ms: u64, bound: Duration) -> PhpStageOne {
    boot_on_free_port(
        |port| php_stage_one_on(dir, limit_ms, bound, port),
        |run: &PhpStageOne| {
            run.code.is_some() && (lost_the_port(&run.stdout) || lost_the_port(&run.stderr))
        },
    )
}

/// One [`php_stage_one`] run whose document names `port`.
#[cfg(feature = "php")]
fn php_stage_one_on(dir: &Path, limit_ms: u64, bound: Duration, port: u16) -> PhpStageOne {
    use blastit_view_php::{PhpRuntime, PhpVersion};
    use std::os::fd::AsRawFd;

    let root = dir.join("devroot");
    for private in [root.clone(), root.join("views"), root.join("views/0")] {
        blastit_testkit::fs::create_private_dirs(&private).expect("the dev root");
        fs::set_permissions(&private, fs::Permissions::from_mode(0o700)).expect("0700");
    }
    let libphp = dir.join("libphp8.4.so");
    let shim = dir.join(php_host::shim_name(84));
    let (libphp_meta, shim_meta) = (
        fs::metadata(&libphp).expect("the libphp stub"),
        fs::metadata(&shim).expect("the shim stub"),
    );
    let config = blastit::config::Config {
        manifest: dir.join("Blastfile"),
        manifest_dir: dir.to_path_buf(),
        port,
        server_port: port,
        log_format: blastit::config::LogFormat::Json,
        libphp: Some(libphp.clone()),
        php_shim_dir: Some(dir.to_path_buf()),
        php: Some(PhpRuntime {
            libphp,
            dev: libphp_meta.dev(),
            ino: libphp_meta.ino(),
            version: PhpVersion::new(8, 4),
            shim,
            shim_dev: shim_meta.dev(),
            shim_ino: shim_meta.ino(),
        }),
        ..blastit::config::Config::default()
    };
    let mut document = config.to_json();
    let object = document.as_object_mut().expect("the document is an object");
    object.insert("probe_timeout_ms".into(), limit_ms.into());
    let path = dir.join("stage1-config.json");
    fs::write(&path, serde_json::to_vec(&document).expect("the document")).expect("write it");
    let file = fs::File::open(&path).expect("open the configuration document");
    rustix::io::fcntl_setfd(&file, rustix::io::FdFlags::empty()).expect("clear FD_CLOEXEC");
    let config = format!("--config-fd={}", file.as_raw_fd());
    let dev_root = format!("--dev-root={}", root.display());
    let started = Instant::now();
    let (pid, collected) = one_shot(
        Path::new(BLASTIT),
        dir,
        &["--stage=1", &config, &dev_root],
        &[],
    )
    .run_with_pid(bound);
    let elapsed = started.elapsed();
    PhpStageOne {
        pid,
        code: collected.status.and_then(|status| status.code()),
        stdout: String::from_utf8_lossy(&collected.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&collected.stderr).into_owned(),
        elapsed,
    }
}

/// A shim whose `worker_init` burns CPU forever: a probe that is busy, not
/// blocked.
#[cfg(feature = "php")]
const SPIN_SHIM_STUB_C: &str = r#"
unsigned blastit_php_abi_version(void) { return 1u; }
unsigned blastit_php_minor(void) { return 804; }

int blastit_php_worker_init(const void *config)
{
    (void)config;
    volatile unsigned long n = 0;
    for (;;) { n++; }
}

int blastit_php_request(const void *request, const void *sink, void *out)
{
    (void)request; (void)sink; (void)out;
    return -1;
}
void blastit_php_worker_shutdown(void) {}
"#;

/// Compiles the 8.4 `libphp` stub and `shim_source` (with `BT_MINOR` 804) into
/// `dir` for [`php_stage_one`] or a `blastit dev` boot, and returns the `libphp`.
#[cfg(feature = "php")]
fn php_pair(dir: &Path, shim_source: &str) -> PathBuf {
    let libphp_source = format!(
        "#define BT_CANARY {}\n#define BT_VERSION {}\n{}",
        quote(&dir.join("libphp.canary").display().to_string()),
        quote("8.4.27"),
        LIBPHP_STUB_C
    );
    let libphp = compile(dir, "libphp8.4.so", &libphp_source, &[]);
    compile(
        dir,
        &php_host::shim_name(84),
        shim_source,
        &[("BT_MINOR", "804".to_string())],
    );
    libphp
}

/// `ADR-0010` §3: the probe has a clock limit, `BLASTIT_PROBE_TIMEOUT_MS`, and a
/// child that spins past it is refused with a sentence that names the limit and
/// the setting.
#[cfg(feature = "php")]
#[test]
fn a_probe_that_spins_is_refused_by_the_clock_limit() {
    const LIMIT_MS: u64 = 1_500;
    let dir = fixture("php-spin", PHP_MANIFEST);
    dir.write("public/index.php", NORMAL_PHP);
    php_pair(dir.path(), SPIN_SHIM_STUB_C);

    let run = php_stage_one(dir.path(), LIMIT_MS, Duration::from_secs(25));
    let all = run.all();
    assert_eq!(run.code, Some(1), "{all}");
    let refusal = refusal_of(&run.stdout, &run.stderr);
    assert_php_refusal(&refusal, "probe clock limit");
    assert!(
        refusal.contains(&format!(
            "the PHP app did not finish loading within {LIMIT_MS} ms"
        )) && refusal.contains("BLASTIT_PROBE_TIMEOUT_MS"),
        "the refusal says the clock limit ended the probe and names the setting: {refusal}"
    );
    assert!(
        !announced_ready(&run.stdout),
        "a refused boot is never ready: {all}"
    );
}

/// `ADR-0010` §3 (#313) and the lab budgets (`common/lab.rs`): a budget the case
/// forwards through the facade (`Forwarded::from_pairs`) reaches stage 0 and then the
/// real entrypoint probe of a boot that starts from an empty environment. Process
/// forwarding is the same `from_lookup` path with `std::env::var_os` as its source;
/// this case does not read the process environment. The limit is far below the 120 s
/// default, so the spinning shim is refused by the clock, and the refusal quotes the
/// forwarded number.
#[cfg(feature = "php")]
#[test]
fn a_lab_probe_budget_from_the_caller_reaches_the_entry_probe() {
    const LAB_LIMIT_MS: &str = "1500";
    let dir = fixture("php-lab-budget", PHP_MANIFEST);
    dir.write("public/index.php", NORMAL_PHP);
    let libphp = php_pair(dir.path(), SPIN_SHIM_STUB_C);
    let libphp_text = libphp.to_string_lossy();
    let shim_dir = dir.path().to_string_lossy();
    let (code, stdout, stderr) = boot_on_free_port(
        |port| {
            let collected = Boot::command(
                dir.path(),
                &[
                    ("BLASTIT_LIBPHP", &libphp_text),
                    ("BLASTIT_PHP_SHIM_DIR", &shim_dir),
                ],
                port,
            )
            .budgets(boot::lab::Forwarded::from_pairs(&[(
                boot::lab::PROBE_TIMEOUT_MS,
                LAB_LIMIT_MS,
            )]))
            .run(BOOT);
            (
                collected.status.and_then(|status| status.code()),
                String::from_utf8_lossy(&collected.stdout).into_owned(),
                String::from_utf8_lossy(&collected.stderr).into_owned(),
            )
        },
        |(_, stdout, stderr): &(Option<i32>, String, String)| {
            lost_the_port(stdout) || lost_the_port(stderr)
        },
    );
    let all = format!("stdout:\n{stdout}\nstderr:\n{stderr}");
    assert_eq!(code, Some(1), "{all}");
    let refusal = refusal_of(&stdout, &stderr);
    assert_php_refusal(&refusal, "lab probe budget");
    assert!(
        refusal.contains(&format!("within {LAB_LIMIT_MS} ms")),
        "the probe ran under the caller's lab budget, not the 120000 ms default: {refusal}"
    );
    assert!(
        !announced_ready(&stdout),
        "a refused boot is never ready: {all}"
    );
}

/// §6/`ADR-0010` §3: a healthy pair is accepted under a small clock limit (it loads
/// in well under a second), and the boot goes on to serve.
#[cfg(feature = "php")]
#[test]
fn a_healthy_pair_is_accepted_within_its_clock_limit() {
    let dir = fixture("php-healthy", PHP_MANIFEST);
    dir.write("public/index.php", NORMAL_PHP);
    let shim_source = format!(
        "#define BT_CANARY {}\n{}",
        quote(&dir.path().join("shim.canary").display().to_string()),
        SHIM_STUB_C
    );
    let libphp = php_pair(dir.path(), &shim_source);
    let mut boot = Boot::start_budgeted(
        dir.path(),
        boot::lab::Forwarded::from_pairs(&[(boot::lab::PROBE_TIMEOUT_MS, "3000")]),
        &[
            ("BLASTIT_LIBPHP", &libphp.to_string_lossy()),
            ("BLASTIT_PHP_SHIM_DIR", &dir.path().to_string_lossy()),
        ],
    );
    let verdict = boot.await_boot();
    let all = boot.all_text();
    boot.stop();
    assert_eq!(verdict, None, "a healthy pair must boot and serve: {all}");
    assert!(
        !all.contains("did not finish loading"),
        "no probe limit tripped: {all}"
    );
}

/// §6/`ADR-0010` §3: a probe child that never finishes loading is killed when the
/// clock limit passes, the refusal names that limit, the shape it wrote proves the
/// containment it was killed in (own process group, its uid, `AF_INET` `EPERM`), and
/// the child is reaped rather than parked.
#[cfg(feature = "php")]
#[test]
fn a_probe_that_never_loads_is_killed_at_the_clock_limit_and_reaped() {
    const LIMIT_MS: u64 = 1_500;
    let dir = fixture("php-hang", PHP_MANIFEST);
    dir.write("public/index.php", NORMAL_PHP);
    let shape = dir.path().join("shape");
    let shim_source = format!(
        "#define BT_SHAPE {}\n{}",
        quote(&shape.display().to_string()),
        HANG_SHIM_STUB_C
    );
    php_pair(dir.path(), &shim_source);
    let route_uid = fs::metadata(dir.path()).expect("the fixture").uid();

    let run = php_stage_one(dir.path(), LIMIT_MS, Duration::from_secs(25));
    let init = run.pid;
    let all = run.all();
    assert_eq!(
        run.code,
        Some(1),
        "a probe that never returns must refuse the boot, not hang it: {all}"
    );
    assert!(
        run.elapsed < Duration::from_secs(20),
        "the {LIMIT_MS} ms clock limit did not bound the boot: {:?}\n{all}",
        run.elapsed
    );
    let refusal = refusal_of(&run.stdout, &run.stderr);
    assert_php_refusal(&refusal, "probe clock limit");
    for expected in [
        format!("the PHP app did not finish loading within {LIMIT_MS} ms"),
        "BLASTIT_PROBE_TIMEOUT_MS".to_string(),
    ] {
        assert!(
            refusal.contains(&expected),
            "the refusal names the clock limit (`{expected}`): {refusal}"
        );
    }
    assert!(
        !announced_ready(&run.stdout),
        "a refused boot is never ready: {all}"
    );

    let text = fs::read_to_string(&shape).unwrap_or_else(|err| {
        panic!(
            "no probe shape was written ({}): {err}\n{all}",
            shape.display()
        )
    });
    let line = text
        .lines()
        .find(|line| line.starts_with("probe "))
        .unwrap_or_else(|| panic!("no `probe` line in the shape file: {text}"));
    let field = |name: &str| -> u32 {
        line.split_whitespace()
            .find_map(|part| part.strip_prefix(&format!("{name}=")))
            .and_then(|value| value.parse().ok())
            .unwrap_or_else(|| panic!("no `{name}` field in `{line}`"))
    };
    let pid = field("pid");
    assert_ne!(pid, init, "the probe is a fork, not the boot: {line}");
    assert_eq!(field("ppid"), init, "the probe is init's child: {line}");
    assert_eq!(
        field("pgid"),
        pid,
        "the probe leads its own process group, which is what `kill(-pgid)` names: {line}"
    );
    assert_eq!(
        field("uid"),
        route_uid,
        "the probe runs as the route's uid: {line}"
    );
    assert_eq!(field("euid"), route_uid, "and owns nothing more: {line}");
    assert_eq!(
        field("inet"),
        1,
        "`EmbeddedView` must answer `socket(AF_INET)` with EPERM before `worker_init`: {line}"
    );
    let deadline = Instant::now() + REAPED;
    while Path::new(&format!("/proc/{pid}")).exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        !Path::new(&format!("/proc/{pid}")).exists(),
        "the boot refused but its probe child (pid {pid}) is still parked:\n{all}"
    );
}

/// §6/`ADR-0010` §3: a `libphp` or shim renamed between stage 0's record and
/// stage 1's re-open is refused by the inode pin, before the listener binds.
///
/// The rename is synchronised on a real boundary, not a poll: the boot is held
/// inside the `execve` that turns stage 0 into stage 1 (`ptrace`, see
/// `exec_stop`), after the pins were recorded and before stage 1 ran one
/// instruction. The rename therefore lands before the re-open on every run, on
/// any host load, and one boot per leg is the whole test: a boot that is not
/// refused loaded a moved object without a comparison, which is exactly what a
/// removed pin looks like.
#[cfg(feature = "php")]
#[test]
fn a_libphp_or_shim_replaced_between_the_stages_is_refused() {
    let source = format!(
        "#define BT_CANARY {}\n#define BT_VERSION {}\n{}",
        quote(""),
        quote("8.4.27"),
        LIBPHP_STUB_C
    );
    // The shim's canary path is the same empty string: a loaded stub would try
    // to open `""` and fail, which is harmless — this leg asserts the pin, not
    // the load.
    let shim_source = format!("#define BT_CANARY {}\n{}", quote(""), SHIM_STUB_C);

    for what in ["libphp", "shim"] {
        let dir = fixture(&format!("php-swap-{what}"), PHP_MANIFEST);
        dir.write("public/index.php", NORMAL_PHP);
        let libphp = compile(dir.path(), "libphp8.4.so", &source, &[]);
        let shim = compile(
            dir.path(),
            &php_host::shim_name(84),
            &shim_source,
            &[("BT_MINOR", "804".to_string())],
        );
        let recorded = if what == "libphp" {
            libphp.clone()
        } else {
            shim.clone()
        };
        let from = dir.path().join(format!("spare-{what}.so"));
        let libphp_text = libphp.to_string_lossy().into_owned();
        let dir_text = dir.path().to_string_lossy().into_owned();
        let env = [
            ("BLASTIT_LIBPHP", libphp_text.as_str()),
            ("BLASTIT_PHP_SHIM_DIR", dir_text.as_str()),
        ];

        fs::copy(&recorded, &from).expect("a byte-identical spare");
        let mut boot = Boot::start_swapped_at_stage1(
            dir.path(),
            &env,
            &Swap {
                from: from.clone(),
                to: recorded.clone(),
            },
            free_port(),
        );
        let code = boot.await_boot();
        // `stop` also drains the readers, so the refusal is in the buffers below.
        boot.stop();
        let all = boot.all_text();
        assert!(
            boot.swapped(),
            "{what}: the boot was never held at its stage-1 `execve` (it ended first, or this \
             host refuses `ptrace` of the test's own child), or the spare could not be \
             moved:\n{all}"
        );
        assert_eq!(
            code,
            Some(Some(1)),
            "{what}: the {what} was moved before stage 1 ran a single instruction, so the \
             inode pin must refuse the boot with exit 1 before anything listens (`None` means \
             it served: the pin was removed — the regression this test exists to catch):\n{all}"
        );
        let pin = all
            .lines()
            .find(|line| line.contains("is not the file stage 0 inspected"))
            .unwrap_or_else(|| panic!("{what}: not the inode pin's sentence:\n{all}"));
        assert!(
            pin.contains(&recorded.display().to_string()),
            "{what}: the refusal names the file that moved: {pin}"
        );
        if what == "shim" {
            assert!(
                pin.contains("shim ") && !pin.contains(&libphp.display().to_string()),
                "{what}: the refusal is the shim's comparison, not the library's: {pin}"
            );
        }
        assert!(
            pin.contains("restore the package and restart blastit"),
            "{what}: and the fix: {pin}"
        );
        assert!(!announced_ready(&boot.stdout_text()), "{what}: {all}");
        assert_never_served(&mut boot, what);
    }
}

/// §6/`R11`: with a real pair the route answers, and no process above the view
/// maps `libphp` or its shim.
#[cfg(feature = "php")]
#[test]
fn no_libphp_is_mapped_above_the_view_worker() {
    let host = php_host::require_host_php("no libphp is mapped above the view worker");
    let dir = fixture("php-maps", PHP_MANIFEST);
    dir.write("public/index.php", NORMAL_PHP);
    let mut boot = Boot::start(
        dir.path(),
        &[
            ("BLASTIT_LIBPHP", &host.libphp.to_string_lossy()),
            (
                "BLASTIT_PHP_SHIM_DIR",
                &host
                    .shim
                    .parent()
                    .expect("a shim directory")
                    .to_string_lossy(),
            ),
        ],
    );
    assert!(
        boot.await_boot().is_none(),
        "this host has {} and {}, so the route must be served: {}",
        host.libphp.display(),
        host.shim.display(),
        boot.all_text()
    );
    let response = boot.get("/");
    assert!(
        response.status == 200 && response.body.contains("blastit-php-ok"),
        "the embedded worker did not answer: {}{}",
        response.head,
        response.body
    );
    let init = boot.pid();
    let maps = fs::read_to_string(format!("/proc/{init}/maps")).expect("init's maps");
    assert!(
        !maps.contains("libphp") && !maps.contains("libblastit_php"),
        "init mapped a PHP image; the load belongs to the worker alone:\n{maps}"
    );
    let views: Vec<u32> = boot
        .events()
        .into_iter()
        .filter(|event| event["event"] == "process.spawned" && event["route"] == ROUTE)
        .filter_map(|event| event["pid"].as_u64())
        .map(|pid| pid as u32)
        .collect();
    let above: Vec<u32> = boot
        .children()
        .into_iter()
        .filter(|pid| !views.contains(pid))
        .collect();
    assert!(
        !above.is_empty(),
        "no role above the view among init's children, so this test would assert nothing"
    );
    let mut denied = 0;
    for pid in &above {
        match fs::read_to_string(format!("/proc/{pid}/maps")) {
            Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => denied += 1,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => panic!("reading /proc/{pid}/maps: {err}"),
            Ok(text) => assert!(
                !text.contains("libphp") && !text.contains("libblastit_php"),
                "/proc/{pid}/maps (a role above the view) holds a PHP image:\n{text}"
            ),
        }
    }
    if effective_uid() == 0 {
        // Root reads every map, so each role was content-checked or gone; the
        // assert above is the witness.
    } else {
        assert!(
            denied > 0,
            "the forked roles must keep PR_SET_DUMPABLE(0): {denied} denied of {}",
            above.len()
        );
    }
    boot.stop();
}

/// A root-owned stage for the PHP files a uid-0 leg pins: a copy of the host's
/// `libphp` and shim, made by this leg's root in a `0755` directory that root made.
///
/// The owner rule (`blastit_sys::pin`, #383 A) admits a pinned file owned by root or
/// by init's uid, and under `make e2e-root` init is root. The host's shim is built
/// under `target/php-sapi` by the user who ran `make php-sapi`, so a boot that pins it
/// in place is refused by name. The deployment legs stage their binaries the same way
/// (`deployment::StagedBinary`).
#[cfg(feature = "php")]
fn root_owned_php_stage(host: &php_host::HostPhp, tag: &str) -> Scratch {
    require_root(tag);
    let stage = Scratch::shared(&std::env::temp_dir(), "blastit-php-stage", tag);
    fs::set_permissions(stage.path(), fs::Permissions::from_mode(0o755))
        .expect("a 0755 stage directory");
    for source in [&host.libphp, &host.shim] {
        let name = source.file_name().expect("a file name");
        let copy = stage.path().join(name);
        fs::copy(source, &copy).unwrap_or_else(|err| panic!("copy {}: {err}", source.display()));
        fs::set_permissions(&copy, fs::Permissions::from_mode(0o644))
            .expect("a 0644 copy of the library");
    }
    stage
}

/// The `BLASTIT_LIBPHP` and `BLASTIT_PHP_SHIM_DIR` a uid-0 PHP boot names: the staged
/// copies of [`root_owned_php_stage`].
#[cfg(feature = "php")]
fn staged_php_paths(host: &php_host::HostPhp, stage: &Scratch) -> (String, String) {
    let libphp = stage
        .path()
        .join(host.libphp.file_name().expect("a libphp file name"));
    (
        libphp.display().to_string(),
        stage.path().display().to_string(),
    )
}

/// A PHP entry another uid owns refuses the boot, and the refusal names the file, its
/// owner and the `chown root` fix (#383 A). The library pair is the root-owned stage,
/// so the entry is the only thing the owner rule can refuse.
#[cfg(feature = "php")]
#[test]
#[ignore = "needs uid 0: run `make e2e-root`"]
fn a_php_entry_another_uid_owns_is_refused_naming_the_file_its_owner_and_the_fix() {
    const LEG: &str =
        "a_php_entry_another_uid_owns_is_refused_naming_the_file_its_owner_and_the_fix";
    require_root(LEG);
    let host = php_host::require_host_php("a PHP entry another uid owns");
    let stage = root_owned_php_stage(&host, "php-owned-entry");
    let (libphp, shim_dir) = staged_php_paths(&host, &stage);
    let dir = fixture("php-owned-entry", PHP_MANIFEST);
    dir.write("public/index.php", NORMAL_PHP);
    let entry = dir.path().join("public/index.php");
    std::os::unix::fs::chown(&entry, Some(1001), None).expect("the entry goes to route uid 1001");
    let mut boot = Boot::start(
        dir.path(),
        &[
            ("BLASTIT_LIBPHP", &libphp),
            ("BLASTIT_PHP_SHIM_DIR", &shim_dir),
        ],
    );
    let verdict = boot.await_boot();
    let all = boot.all_text();
    boot.stop();
    assert!(
        verdict.is_some(),
        "an entry another uid owns must refuse the boot: {all}"
    );
    let owned = format!("{} is a file owned by uid 1001", entry.display());
    let fix = format!("chown root {}", entry.display());
    assert!(
        all.contains(&owned) && all.contains(&fix),
        "the refusal names the file, its owner and the fix: {owned} / {fix}\n{all}"
    );
}

/// The allowed twin of the refusal above: a root-owned entry beside the root-owned
/// stage is admitted, and the worker serves.
#[cfg(feature = "php")]
#[test]
#[ignore = "needs uid 0: run `make e2e-root`"]
fn a_root_owned_php_entry_beside_the_root_owned_stage_is_served() {
    const LEG: &str = "a_root_owned_php_entry_beside_the_root_owned_stage_is_served";
    require_root(LEG);
    let host = php_host::require_host_php("a root-owned PHP entry");
    let stage = root_owned_php_stage(&host, "php-root-entry");
    let (libphp, shim_dir) = staged_php_paths(&host, &stage);
    let dir = fixture("php-root-entry", PHP_MANIFEST);
    dir.write("public/index.php", NORMAL_PHP);
    let mut boot = Boot::start(
        dir.path(),
        &[
            ("BLASTIT_LIBPHP", &libphp),
            ("BLASTIT_PHP_SHIM_DIR", &shim_dir),
        ],
    );
    let verdict = boot.await_boot();
    let all = boot.all_text();
    assert!(verdict.is_none(), "a root-owned pair must be served: {all}");
    assert!(boot.get("/").status == 200, "the worker answers");
    boot.stop();
}

/// §6: there is no PHP server beside the library — no `php-fpm`, no FastCGI
/// socket, no second listener. The route is served, so a process tree that
/// carries one would be the fallback the architecture forbids.
#[cfg(feature = "php")]
#[test]
#[ignore = "needs uid 0: run `make e2e-root`"]
fn no_php_server_stands_between_blastit_and_the_library() {
    require_root("no_php_server_stands_between_blastit_and_the_library");
    let host = php_host::require_host_php("no PHP server stands between blastit and the library");
    // The host's shim is owned by the uid that built it, so the pair boots from the
    // root-owned stage: the owner rule (#383 A) admits root's files under uid 0.
    let stage = root_owned_php_stage(&host, "php-beside");
    let (libphp, shim_dir) = staged_php_paths(&host, &stage);
    let dir = fixture("php-beside", PHP_MANIFEST);
    dir.write("public/index.php", NORMAL_PHP);
    let mut boot = Boot::start(
        dir.path(),
        &[
            ("BLASTIT_LIBPHP", &libphp),
            ("BLASTIT_PHP_SHIM_DIR", &shim_dir),
        ],
    );
    assert!(
        boot.await_boot().is_none(),
        "the route must be served: {}",
        boot.all_text()
    );
    assert!(boot.get("/").status == 200, "the worker answers");

    // The real socket tables of the forked tree: every socket descriptor the
    // tree holds is matched, by inode, against the network namespace's TCP and
    // Unix tables (`/proc/<pid>/net/{tcp,unix}`). A CGI/FastCGI server would be
    // a second listener (TCP) or a named Unix socket in that set.
    //
    // A forked role keeps `PR_SET_DUMPABLE(0)`, so its descriptor table is
    // `EACCES` to an unprivileged reader: this leg is root-only (`make e2e-root`)
    // and reads every table.
    let init = boot.pid();
    let mut fds = socket_inodes(init);
    assert!(
        !fds.is_empty(),
        "init's socket table is empty for uid {}, so no socket could be attributed",
        effective_uid()
    );
    let mut tree = vec![init];
    let mut index = 0;
    while index < tree.len() {
        let pid = tree[index];
        index += 1;
        fds.extend(socket_inodes(pid));
        if let Ok(text) = fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")) {
            tree.extend(
                text.split_whitespace()
                    .filter_map(|pid| pid.parse::<u32>().ok()),
            );
        }
    }
    let listeners = tcp_listeners(init, &fds);
    assert_eq!(
        listeners.len(),
        1,
        "the tree must listen on exactly the http port: {listeners:?} (tree {tree:?})"
    );
    assert_eq!(
        listeners[0], boot.port,
        "the only listener in the tree is the http port"
    );
    let named: Vec<String> = unix_paths(init, &fds);
    for path in &named {
        let lower = path.to_ascii_lowercase();
        assert!(
            !lower.contains("php") && !lower.contains("fastcgi") && !lower.contains("cgi"),
            "a FastCGI socket stands between Blastit and PHP: {path}"
        );
    }
    boot.stop();
}

/// The socket inodes `pid` holds, from its descriptor table.
#[cfg(feature = "php")]
fn socket_inodes(pid: u32) -> Vec<u64> {
    let mut inodes = Vec::new();
    for entry in fs::read_dir(format!("/proc/{pid}/fd"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let Ok(target) = fs::read_link(entry.path()) else {
            continue;
        };
        let text = target.to_string_lossy().into_owned();
        if let Some(inode) = text
            .strip_prefix("socket:[")
            .and_then(|rest| rest.strip_suffix(']'))
            .and_then(|digits| digits.parse().ok())
        {
            inodes.push(inode);
        }
    }
    inodes
}

/// The local ports (`LISTEN`, state `0A`) of the sockets in `wanted`, from the
/// network namespace's `/proc/<pid>/net/tcp`.
#[cfg(feature = "php")]
fn tcp_listeners(pid: u32, wanted: &[u64]) -> Vec<u16> {
    let table = fs::read_to_string(format!("/proc/{pid}/net/tcp")).unwrap_or_default();
    let mut ports = Vec::new();
    for line in table.lines().skip(1) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 10 || fields[3] != "0A" {
            continue;
        }
        let inode: u64 = fields[9].parse().unwrap_or(0);
        if !wanted.contains(&inode) {
            continue;
        }
        if let Some((_, port)) = fields[1].rsplit_once(':')
            && let Ok(port) = u16::from_str_radix(port, 16)
        {
            ports.push(port);
        }
    }
    ports
}

/// The path of every named Unix socket in `wanted`, from
/// `/proc/<pid>/net/unix` (unnamed channels have no path and are ignored).
#[cfg(feature = "php")]
fn unix_paths(pid: u32, wanted: &[u64]) -> Vec<String> {
    let table = fs::read_to_string(format!("/proc/{pid}/net/unix")).unwrap_or_default();
    let mut paths = Vec::new();
    for line in table.lines().skip(1) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 8 {
            continue;
        }
        let inode: u64 = fields[6].parse().unwrap_or(0);
        if wanted.contains(&inode) {
            paths.push(fields[7..].join(" "));
        }
    }
    paths
}

// ------------------------------------------------- production stage 1 re-read

/// The configuration document stage 0 hands stage 1: a path and no record of
/// what stage 0 approved.
#[cfg(feature = "python")]
fn config_document(dir: &Path, port: u16) -> Vec<u8> {
    let config = blastit::config::Config {
        manifest: dir.join("Blastfile"),
        manifest_dir: dir.to_path_buf(),
        port,
        server_port: port,
        log_format: blastit::config::LogFormat::Json,
        ..blastit::config::Config::default()
    };
    serde_json::to_vec(&config.to_json()).expect("the configuration document")
}

/// Runs `blastit --stage=1 --config-fd=N` over `document`.
#[cfg(feature = "python")]
fn stage_one(dir: &Path, document: &[u8]) -> (Option<i32>, String, String) {
    let path = dir.join("stage1-config.json");
    fs::write(&path, document).expect("write the configuration document");
    let file = fs::File::open(&path).expect("open the configuration document");
    let fd = {
        use std::os::fd::AsRawFd;
        file.as_raw_fd()
    };
    // The child inherits this descriptor at this number, exactly as stage 0
    // hands stage 1 its pipe.
    rustix::io::fcntl_setfd(&file, rustix::io::FdFlags::empty()).expect("clear FD_CLOEXEC");
    let config = format!("--config-fd={fd}");
    let collected = one_shot(Path::new(BLASTIT), dir, &["--stage=1", &config], &[]).run(BOOT);
    drop(file);
    (
        collected.status.and_then(|status| status.code()),
        String::from_utf8_lossy(&collected.stdout).into_owned(),
        String::from_utf8_lossy(&collected.stderr).into_owned(),
    )
}

/// A raw-body manifest with the acknowledgement as the caller wrote it.
#[cfg(feature = "python")]
fn raw_manifest(acknowledgement: &str) -> String {
    format!(
        "app \"app\"\nentrypoint python \"app:application\"\n\nview upload POST \"/upload\" {{\n    \
         body raw{acknowledgement}\n}}\n"
    )
}

/// §6: production stage 1 (the process that binds and forks) refuses a
/// unacknowledged `body raw` route, in the format it was configured with.
#[cfg(feature = "python")]
#[test]
fn production_refuses_a_raw_route_without_the_acknowledgement() {
    for format in [
        blastit::config::LogFormat::Json,
        blastit::config::LogFormat::Pretty,
    ] {
        let dir = fixture("raw", &raw_manifest(""));
        let port = free_port();
        let config = blastit::config::Config {
            manifest: dir.path().join("Blastfile"),
            manifest_dir: dir.path().to_path_buf(),
            port,
            server_port: port,
            log_format: format,
            ..blastit::config::Config::default()
        };
        let document = serde_json::to_vec(&config.to_json()).expect("the document");
        let (code, stdout, stderr) = stage_one(dir.path(), &document);
        assert_eq!(code, Some(1), "stdout={stdout:?} stderr={stderr:?}");
        let refusal = refusal_of(&stdout, &stderr);
        assert!(
            refusal.contains(RAW_REFUSAL),
            "the refusal is §10.2's sentence: {refusal}\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
        assert!(
            refusal.contains("view \"upload\"") && refusal.contains("body raw unvalidated"),
            "the refusal names the view and the node that fixes it: {refusal}"
        );
        assert!(
            !announced_ready(&stdout),
            "a refused boot never announces `ready`: {stdout}"
        );
        assert_port_closed(port, "the unacknowledged raw route");
    }
}

/// §6: a manifest rewritten between stage 0's approval and stage 1's re-read is
/// refused with the same sentence — the document carries a path, not a digest,
/// so stage 1 must re-apply the gate.
#[cfg(feature = "python")]
#[test]
fn a_manifest_edited_after_stage_zero_approved_it_is_still_refused() {
    let dir = fixture("toctou", &raw_manifest(" unvalidated\n"));
    let port = free_port();
    let document = config_document(dir.path(), port);
    let text = String::from_utf8_lossy(&document).into_owned();
    assert!(
        text.contains(&*dir.path().join("Blastfile").to_string_lossy()),
        "the document carries the manifest's path: {text}"
    );
    assert!(
        !text.contains("unvalidated") && !text.contains("body raw"),
        "the document carries no record of what stage 0 approved: {text}"
    );
    // The edit, between the stages: the acknowledgement is gone.
    fs::write(dir.path().join("Blastfile"), raw_manifest("")).expect("rewrite Blastfile");

    let (code, stdout, stderr) = stage_one(dir.path(), &document);
    assert_eq!(
        code,
        Some(1),
        "the re-read refuses the edited manifest\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    let refusal = refusal_of(&stdout, &stderr);
    assert!(
        refusal.contains(RAW_REFUSAL),
        "the re-read refuses with the same sentence: {refusal}"
    );
    assert!(
        !announced_ready(&stdout),
        "the edited manifest never reaches a serving boot on {port}: {stdout}"
    );
    assert_port_closed(port, "the tampered manifest re-read");
}

/// #378: stage 1 takes its boot mode from the document and refuses one that lacks
/// the member. A missing `production` is never read as `false`, the mode in which
/// a runaway view is not recycled, so the boot stops before it binds.
#[cfg(feature = "python")]
#[test]
fn stage_one_refuses_a_document_without_the_production_member() {
    let dir = fixture("no-production", "view all regex '.*' {}\n");
    let port = free_port();
    let mut value: serde_json::Value =
        serde_json::from_slice(&config_document(dir.path(), port)).expect("the document");
    let removed = value
        .as_object_mut()
        .and_then(|object| object.remove("production"));
    assert!(removed.is_some(), "the document carries `production`");
    let document = serde_json::to_vec(&value).expect("the document");

    let (code, stdout, stderr) = stage_one(dir.path(), &document);
    assert!(
        code.is_some_and(|code| code != 0),
        "a document without `production` must refuse:\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    // A missing member is serde's "missing field" error, which the reader passes
    // through (wire/read.rs `bool_error`) and the document reports as absent.
    let refusal = refusal_of(&stdout, &stderr);
    assert!(
        refusal.contains("production: the field is missing"),
        "the refusal names the missing member: {refusal}\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        !announced_ready(&stdout),
        "a refused boot never announces `ready`: {stdout}"
    );
    assert_port_closed(port, "a document without the production member");
}

/// #378: a `production` that is present but is not a boolean is refused in the
/// field's own words, never read as `false`, and the boot stops before it binds.
#[cfg(feature = "python")]
#[test]
fn stage_one_refuses_a_document_with_a_non_boolean_production_member() {
    let dir = fixture("bad-production", "view all regex '.*' {}\n");
    let port = free_port();
    let mut value: serde_json::Value =
        serde_json::from_slice(&config_document(dir.path(), port)).expect("the document");
    let replaced = value
        .as_object_mut()
        .and_then(|object| object.insert("production".to_string(), "yes".into()));
    assert!(replaced.is_some(), "the document carries `production`");
    let document = serde_json::to_vec(&value).expect("the document");

    let (code, stdout, stderr) = stage_one(dir.path(), &document);
    assert!(
        code.is_some_and(|code| code != 0),
        "a document with a non-boolean `production` must refuse:\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    let refusal = refusal_of(&stdout, &stderr);
    assert!(
        refusal.contains("production: must be true or false"),
        "the refusal names the member and its type: {refusal}\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        !announced_ready(&stdout),
        "a refused boot never announces `ready`: {stdout}"
    );
    assert_port_closed(port, "a document with a non-boolean production member");
}

// ------------------------------------------------------- build without python

/// A build without the `python` feature refuses a WSGI manifest in stage 0,
/// naming the artifact that *can* serve it — never `app_rule`'s `BLASTIT_APP`
/// advice, which no operator of that binary can act on.
#[cfg(not(feature = "python"))]
#[test]
fn a_wsgi_manifest_is_refused_by_the_capability_gate() {
    let capability = "this build has no Python support (built without feature \"python\")";
    let install = "install the Python package: uv add blastit";
    let app_rule = "BLASTIT_APP: the WSGI callable (`module:attribute`) is required";

    let dir = fixture("no-python", "view web regex '.*' {}\n");
    let (code, stdout, stderr) = run_dev(dir.path(), &[], BOOT);
    assert_eq!(code, Some(1), "stdout={stdout:?} stderr={stderr:?}");
    assert_eq!(stdout, "", "a startup error writes nothing on stdout");
    assert!(
        stderr.contains("view \"web\"") && stderr.contains(capability) && stderr.contains(install),
        "the gate's own sentence and the fix: {stderr}"
    );
    assert!(
        stderr.contains("`static` mount") && stderr.contains("`entrypoint php`"),
        "the fix names the file's own executors: {stderr}"
    );
    assert!(
        !stderr.contains(app_rule),
        "the capability gate answered: {stderr}"
    );
}

/// A PHP-only manifest is **not** a WSGI manifest: the interpreter gate must
/// stay silent, and the boot is refused by the PHP discovery gate for the
/// library this build does not carry — never by `app_rule`, never by
/// installing Python.
#[cfg(all(not(feature = "python"), feature = "php"))]
#[test]
fn a_php_only_manifest_is_refused_by_the_php_discovery_gate() {
    let capability = "this build has no Python support (built without feature \"python\")";
    let install = "install the Python package: uv add blastit";
    let app_rule = "BLASTIT_APP: the WSGI callable (`module:attribute`) is required";
    let php = fixture(
        "php-only",
        "entrypoint php \"public/index.php\"\n\nview app regex '.*' {}\n",
    );
    php.write("public/index.php", "<?php echo \"ok\\n\";");
    let not_a_library = php.write("libphp.so", "not an ELF object");
    let (code, stdout, stderr) = run_dev(
        php.path(),
        &[("BLASTIT_LIBPHP", &not_a_library.to_string_lossy())],
        BOOT,
    );
    assert_eq!(code, Some(1), "stdout={stdout:?} stderr={stderr:?}");
    assert_eq!(stdout, "", "a startup error writes nothing on stdout");
    assert!(
        stderr.contains("route \"app\"") && stderr.contains("entrypoint php \"public/index.php\""),
        "the discovery gate names the route and its entry: {stderr}"
    );
    let all = format!("{stdout}{stderr}");
    assert!(
        !all.contains(capability) && !all.contains(install),
        "a PHP route needs no interpreter: {all}"
    );
    assert!(
        !all.contains(app_rule),
        "a PHP route is its own executor: {all}"
    );
    assert!(
        stderr.contains("install the PHP embed package"),
        "the discovery gate answered instead: {stderr}"
    );
}

// ------------------------------------------- a Vite project in a build with no Node

/// `#520` follow-up: a `blastit dev` project with Vite installed beside its `Blastfile` is
/// Vite's to serve, so a build without the `node` feature (a `--features php`-style build)
/// refuses it with what it lacks, and never with a Python, `BLASTIT_APP` or WSGI sentence.
#[cfg(not(feature = "node"))]
#[test]
fn a_vite_project_is_refused_by_a_build_without_node_not_by_python() {
    let refusal = "found Vite in node_modules beside the Blastfile, but this build has no Node \
                   support (built without feature \"node\"), so it cannot serve a Vite project; \
                   build with the node feature";
    let dir = fixture("vite-no-node", "view site \"/*\" {\n}\n");
    dir.write(
        "node_modules/vite/package.json",
        "{ \"version\": \"8.4.1\" }\n",
    );
    let (code, stdout, stderr) = run_dev(dir.path(), &[], BOOT);
    assert_eq!(code, Some(1), "stdout={stdout:?} stderr={stderr:?}");
    assert_eq!(stdout, "", "a startup error writes nothing on stdout");
    assert!(
        stderr.contains(refusal),
        "the refusal names what was found and what is missing: {stderr}"
    );
    let all = format!("{stdout}{stderr}");
    for word in ["Python", "BLASTIT_APP", "WSGI"] {
        assert!(
            !all.contains(word),
            "{word} is named for a Vite project: {all}"
        );
    }
}

// ------------------------------------------------- a Python app that never loads

/// The one-view deployment fixture whose app is `source`, and the command that boots it
/// as root from a staged copy of the binary, with the probe limit the lab gives it.
#[cfg(feature = "python")]
fn loading_boot(
    tag: &str,
    source: &str,
    limit_ms: &str,
    port: u16,
) -> (Scratch, deployment::StagedBinary, BootCommand) {
    let dir = fixture_in(&deployment::fixture_root(), tag, WSGI_MANIFEST);
    // `MARKER` is the file the app creates once its import has begun.
    let marker = dir.path().join("importing");
    dir.write(
        "app.py",
        source.replace("MARKER", &marker.to_string_lossy()),
    );
    let staged = deployment::StagedBinary::new(tag);
    let manifest = dir.path().join("Blastfile");
    let boot = one_shot(
        &staged.path(),
        dir.path(),
        &[],
        &[
            ("BLASTIT_APP", "app:application"),
            ("BLASTIT_MANIFEST", &manifest.to_string_lossy()),
            ("PYTHONPATH", &dir.path().to_string_lossy()),
            ("BLASTIT_UID_BASE", "48500"),
            ("BLASTIT_LOG_FORMAT", "json"),
            ("PORT", &port.to_string()),
        ],
    )
    .budgets(boot::lab::Forwarded::from_pairs(&[(
        boot::lab::PROBE_TIMEOUT_MS,
        limit_ms,
    )]));
    (dir, staged, boot)
}

/// A production boot whose app never finishes importing is refused when the probe limit
/// passes: one sentence, exit `1`, no listener left behind.
#[cfg(feature = "python")]
#[test]
#[ignore = "needs uid 0: run `make e2e-root`"]
fn a_production_app_that_never_finishes_loading_is_refused_at_the_limit() {
    require_root("a_production_app_that_never_finishes_loading_is_refused_at_the_limit");
    let port = free_port();
    let (_dir, _staged, boot) = loading_boot("load-limit", "while True:\n    pass\n", "2000", port);
    let collected = boot.run(BOOT);
    let refusal = refusal_of(
        &String::from_utf8_lossy(&collected.stdout),
        &String::from_utf8_lossy(&collected.stderr),
    );
    assert_eq!(
        collected.status.and_then(|status| status.code()),
        Some(1),
        "the boot must refuse with exit 1: {refusal}"
    );
    assert!(
        refusal.contains("the Python app did not finish loading within 2000 ms")
            && refusal.contains("BLASTIT_PROBE_TIMEOUT_MS"),
        "the refusal names the app, the limit and the variable: {refusal}"
    );
    assert_port_closed(port, "a refused load");
}

/// `SIGTERM` stops a production boot that is still loading its app: exit `0`, port closed.
#[cfg(feature = "python")]
#[test]
#[ignore = "needs uid 0: run `make e2e-root`"]
fn sigterm_stops_a_production_boot_that_is_still_loading() {
    require_root("sigterm_stops_a_production_boot_that_is_still_loading");
    let port = free_port();
    let source = "open('MARKER', 'w').close()\nwhile True:\n    pass\n";
    let (dir, _staged, boot) = loading_boot("load-sigterm", source, "120000", port);
    let marker = dir.path().join("importing");
    let mut running = boot.spawn(port);
    let deadline = Instant::now() + BOOT;
    while !marker.exists() {
        assert!(
            Instant::now() < deadline && running.child.try_wait().expect("the boot").is_none(),
            "the app was never imported: {}{}",
            running.stdout_text(),
            running.stderr_text()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    running.sigterm();
    let stopped = Instant::now() + BOOT;
    let status = loop {
        if let Some(status) = running.child.try_wait().expect("the boot") {
            break status;
        }
        assert!(
            Instant::now() < stopped,
            "SIGTERM did not stop a boot that is still loading: {}{}",
            running.stdout_text(),
            running.stderr_text()
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(
        status.code(),
        Some(0),
        "a stop during the load is a clean exit"
    );
    assert_port_closed(port, "a stopped load");
}

// ------------------------------- a queued request for a busy Node view, production (Node)
// `TESTING_PLAN.md` §4: a production boot keeps the queue timeout for a ready view that is
// busy. Only a `blastit dev` boot with a Node view relaxes it to the load limit
// (`busy_queue_limit`); this leg pins that production does not, on the real binary as root.

/// The busy-view Blastfile: one Node entry that answers every path.
#[cfg(all(feature = "python", feature = "node"))]
const BUSY_BLASTFILE: &str =
    "app \"busy\"\n\nentrypoint node \"busy.mjs\"\n\nview site \"/*\" {}\n";

/// `GET path` on the production boot at `port`, from a thread of its own. A deployment's
/// streams cannot be shared across threads, so the thread carries the port and writes the
/// request `Running::get` writes: the deployment's own `Host`, on a fresh connection.
#[cfg(all(feature = "python", feature = "node"))]
fn get_on_thread(port: u16, path: &str) -> views::Response {
    let wire = views::frame("blastit.test", "GET", path, &[], views::Body::Empty);
    views::round_trip(port, &wire, views::REQUEST_TIMEOUT)
        .unwrap_or_else(|| panic!("no answer for GET {path} on port {port}"))
}

/// A request queued behind a production Node view's only worker is refused `503 queue
/// timeout` at `BLASTIT_QUEUE_TIMEOUT`, while the request the view holds is answered.
/// Root only (`make e2e-root`).
#[cfg(all(feature = "python", feature = "node"))]
#[test]
#[ignore = "needs uid 0: run `make e2e-root`"]
fn a_production_queued_request_for_a_busy_node_view_is_refused_at_the_queue_timeout() {
    require_root(
        "a_production_queued_request_for_a_busy_node_view_is_refused_at_the_queue_timeout",
    );
    for (candidate, _) in node_boot::node_candidates() {
        let deployment = deployment::Deployment::start_node_named(
            "busy",
            DEPLOY_UID_BASE,
            BUSY_BLASTFILE,
            &[
                ("package.json", WS_PACKAGE),
                ("package-lock.json", WS_LOCK),
                ("busy.mjs", node_boot::BUSY_HANDLER),
            ],
            &[
                ("BLASTIT_QUEUE_TIMEOUT", "1s"),
                ("BLASTIT_VIEW_MAX_WORKERS", "1"),
            ],
            (&candidate, deployment::NodeNamed::Copy),
        );
        let staged = deployment
            .staged_node()
            .expect("a Node boot stages its node");
        let line = node_boot::probe_node(&staged, "the staged copy").version;
        let port = deployment.port;
        let (slow, fast) = std::thread::scope(|scope| {
            let held = scope.spawn(move || get_on_thread(port, "/slow"));
            std::thread::sleep(Duration::from_millis(500));
            let queued = deployment.get("/fast");
            (held.join().expect("the held request thread"), queued)
        });
        assert_eq!(
            slow.status,
            200,
            "{line}: the request the view holds answers 200:\n{}",
            boot_text(&deployment)
        );
        assert_eq!(
            fast.status,
            503,
            "{line}: production refuses the queued request at the queue timeout, got {} {:?}:\n{}",
            fast.status,
            fast.body,
            boot_text(&deployment)
        );
        assert_eq!(
            fast.body, "queue timeout\n",
            "{line}: the refusal names the queue timeout"
        );
    }
}
