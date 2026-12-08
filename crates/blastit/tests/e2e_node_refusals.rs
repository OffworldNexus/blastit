#![allow(clippy::unwrap_used, clippy::expect_used)]
// The gate under test is the `node` build's: a build without the feature refuses at its own gate.
#![cfg(feature = "node")]
//! `ADR-0018` §4–§6 — `entrypoint node` at stage 0, through the real `blastit`.
//!
//! Each case is one fixture project in `CARGO_TARGET_TMPDIR` and one run of the
//! binary: `blastit check` (refusals exit `2`) or `blastit dev` (refusals exit
//! `1`). The Node binary is a shell stub that prints the version it is told to,
//! so the probe's own answer is what the gate reads.
//!
//! The refusal lines are compared whole: the head each command prints
//! (`blastit check: `, `blastit dev: `) is part of the line, so a message that
//! carries its own `blastit` head fails here. Production `blastit` prints the
//! same sentence behind its `blastit: ` head, but it needs the isolation
//! capabilities and is not reachable unprivileged; the deployment-only
//! provenance legs (`R7`) are the same, so they are not exercised here.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant, SystemTime};

use blastit_testkit::{child, scratch::Scratch};

/// The loopback ports every boot here takes: a reserved one, never `8080`.
#[path = "common/ports.rs"]
mod ports;

/// Running the installed copy the refusal test makes, with the retry on `ETXTBSY`.
#[path = "common/exec.rs"]
#[allow(dead_code)]
mod exec;

use ports::{boot_on_free_port, output_lost_the_port};

const BINARY: &str = env!("CARGO_BIN_EXE_blastit");

/// The one-line Blastfile every case names: a built handler and one view.
const BLASTFILE: &str = "entrypoint node \"dist/server/handler.mjs\"\n\nview page GET \"/*\" {}\n";

const CHECK: &str = "blastit check: ";
const DEV: &str = "blastit dev: ";

/// One fixture project under `CARGO_TARGET_TMPDIR`: removed when the case passes,
/// kept with its files when it panics.
struct Fixture {
    dir: PathBuf,
    _scratch: Scratch,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let scratch = Scratch::private(
            Path::new(env!("CARGO_TARGET_TMPDIR")),
            "e2e-node-refusals",
            name,
        );
        let dir = scratch.path().to_path_buf();
        blastit_testkit::fs::create_private_dirs(&dir.join("empty")).expect("create the fixture");
        fs::write(dir.join("Blastfile"), BLASTFILE).expect("write the Blastfile");
        Self {
            dir,
            _scratch: scratch,
        }
    }

    /// Writes `rel` with its modification time `age` seconds in the past.
    fn file(&self, rel: &str, body: &str, age: u64) {
        let path = self.dir.join(rel);
        blastit_testkit::fs::create_dirs(path.parent().expect("a parent directory"))
            .expect("create directory");
        fs::write(&path, body).expect("write the file");
        let time = SystemTime::now() - Duration::from_secs(age);
        fs::File::options()
            .write(true)
            .open(&path)
            .expect("open the file")
            .set_modified(time)
            .expect("set the modification time");
    }

    /// A `node` that answers `--version` with `version`, in its own directory.
    fn stub(&self, dir: &str, version: &str) -> PathBuf {
        let path = self.dir.join(dir).join("node");
        blastit_testkit::fs::create_dirs(path.parent().expect("a parent directory"))
            .expect("create directory");
        fs::write(&path, format!("#!/bin/sh\necho {version}\n")).expect("write the stub");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod the stub");
        path
    }

    /// A symbolic link at `rel` that names `target` exactly as given.
    fn link(&self, rel: &str, target: &Path) -> PathBuf {
        let path = self.dir.join(rel);
        blastit_testkit::fs::create_dirs(path.parent().expect("a parent directory"))
            .expect("create directory");
        symlink(target, &path).expect("link the node");
        path
    }

    /// A stub `node` of Node 22.1.0 as a `BLASTIT_NODE` value.
    fn node22(&self) -> String {
        self.stub("ok", "v22.1.0").to_string_lossy().into_owned()
    }

    /// A Node project a build has just made: the sources are two minutes old and
    /// the handler is fresh. `lock` is the lockfile to write, if any.
    fn built_project(&self, lock: Option<&str>) {
        self.file(
            "package.json",
            "{ \"scripts\": { \"build\": \"vite build\" } }",
            120,
        );
        if let Some(lock) = lock {
            self.file(lock, "lock\n", 120);
        }
        self.file("src/routes/+page.ts", "export {};\n", 120);
        self.file("dist/server/handler.mjs", "export const handler = 1;\n", 0);
    }
}

/// The command for `blastit <args>` in the fixture, with `PATH` pointing at an
/// empty directory unless `env` says otherwise.
fn command(fixture: &Fixture, args: &[&str], env: &[(&str, &str)]) -> Command {
    let mut command = Command::new(BINARY);
    command
        .args(args)
        .env_clear()
        .env("PATH", fixture.dir.join("empty"))
        .current_dir(&fixture.dir)
        .stdin(Stdio::null());
    for (name, value) in env {
        command.env(name, value);
    }
    command
}

/// One run of `blastit <command>` in the fixture.
fn blastit(fixture: &Fixture, command_word: &str, env: &[(&str, &str)]) -> Output {
    command(fixture, &[command_word], env)
        .output()
        .expect("run blastit")
}

/// `blastit dev` on a port the shared helper reserves, never the default `8080`.
/// A refusal exits before it binds, so nothing here retries.
fn run_dev(fixture: &Fixture, env: &[(&str, &str)]) -> Output {
    boot_on_free_port(
        |port| {
            command(fixture, &["dev", "--port", &port.to_string()], env)
                .output()
                .expect("run blastit dev")
        },
        output_lost_the_port,
    )
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn exit(output: &Output) -> Option<i32> {
    output.status.code()
}

/// Asserts that `line` is one whole line of stderr, so a doubled head fails.
fn assert_line(output: &Output, line: &str) {
    let text = stderr(output);
    assert!(
        text.lines().any(|candidate| candidate == line),
        "expected the line {line:?} on stderr; exit {:?}:\n{text}",
        exit(output)
    );
}

/// Asserts that the Node gate let the boot through: no `entrypoint node` sentence
/// on either stream, so whatever the command does next, the gate is not why it
/// stopped.
fn assert_gate_passed(output: &Output) {
    let text = format!(
        "{}{}",
        stderr(output),
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(
        !text.contains("entrypoint node"),
        "the Node gate refused a file it should accept (exit {:?}):\n{text}",
        exit(output)
    );
}

/// Runs `blastit <args>` and returns its output once it exits. A boot that
/// passes every gate serves until it is stopped, so a run still going at `within`
/// is killed, and this panics naming what it wrote.
fn run_for(fixture: &Fixture, args: &[&str], env: &[(&str, &str)], within: Duration) -> Output {
    let mut process = command(fixture, args, env);
    process.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = process.spawn().expect("run blastit");
    child::output(&mut child, within)
}

/// `blastit dev` for at most `within` on a port the shared helper reserves. A
/// boot that lost its port to another process is retried on a fresh one.
fn run_dev_for(fixture: &Fixture, env: &[(&str, &str)], within: Duration) -> Output {
    boot_on_free_port(
        |port| run_for(fixture, &["dev", "--port", &port.to_string()], env, within),
        output_lost_the_port,
    )
}

/// An installed `blastit` whose Node view shim is not beside it. The copy sits in a
/// directory with no `target` ancestor, so the `target/node-shim` search that `dev`
/// and `check` make for a source build finds nothing, and the refusal names the
/// package, the archive and the source-checkout fix.
#[test]
fn an_installed_blastit_without_its_shim_names_the_package_and_the_archive() {
    let fixture = Fixture::new("no-shim");
    let installed = Scratch::private(&std::env::temp_dir(), "e2e-node-refusals", "installed");
    if installed
        .path()
        .ancestors()
        .any(|dir| dir.file_name() == Some(std::ffi::OsStr::new("target")))
    {
        panic!(
            "the temporary directory {} sits under a target/ directory, so the installed copy \
             would find the source checkout's node-shim: set TMPDIR outside a target/ directory",
            std::env::temp_dir().display()
        );
    }
    let copy = installed.path().join("bin/blastit");
    blastit_testkit::fs::create_dirs(copy.parent().expect("a parent directory"))
        .expect("create the install");
    fs::copy(BINARY, &copy).expect("copy the binary");
    let libc = if cfg!(target_env = "musl") {
        "musl"
    } else {
        "gnu"
    };
    let shim = format!("libblastit_node-{}-{libc}.node", std::env::consts::ARCH);
    let check = exec::output(
        Command::new(&copy)
            .arg("check")
            .env_clear()
            .env("PATH", fixture.dir.join("empty"))
            .env("BLASTIT_NODE", fixture.node22())
            .current_dir(&fixture.dir)
            .stdin(Stdio::null()),
    )
    .expect("run the installed blastit");
    assert_eq!(exit(&check), Some(2), "{}", stderr(&check));
    assert_line(
        &check,
        &format!(
            "{CHECK}no Node view shim ({shim}) beside the blastit executable: install the blastit-node package (apt-get or dnf install blastit-node; it needs Node 22 or later) or the release archive, which both ship it; from a source checkout run make install"
        ),
    );
}

#[test]
fn a_host_without_node_names_blastit_node_in_check_and_dev() {
    let fixture = Fixture::new("missing");
    let line = "no node found on PATH: install Node 22 or later (NodeSource packages it), or set BLASTIT_NODE to its path";
    let check = blastit(&fixture, "check", &[]);
    assert_eq!(exit(&check), Some(2), "{}", stderr(&check));
    assert_line(&check, &format!("{CHECK}{line}"));

    let dev = run_dev(&fixture, &[]);
    assert_eq!(exit(&dev), Some(1), "{}", stderr(&dev));
    assert_line(&dev, &format!("{DEV}{line}"));
}

#[test]
fn a_node_older_than_22_is_refused_by_version_and_names_blastit_node() {
    let fixture = Fixture::new("old");
    let stub = fixture.stub("old", "v20.0.0");
    let stub = stub.to_string_lossy().into_owned();

    let check = blastit(&fixture, "check", &[("BLASTIT_NODE", &stub)]);
    assert_eq!(exit(&check), Some(2), "{}", stderr(&check));
    let text = stderr(&check);
    let floor = "is v20.0.0; Node 22 or later is required: install Node 22 or later (NodeSource packages it), or set BLASTIT_NODE to a Node 22+ binary";
    assert!(
        text.lines()
            .any(|line| line.starts_with(&format!("{CHECK}node at ")) && line.ends_with(floor)),
        "{text}"
    );

    let dev = run_dev(&fixture, &[("BLASTIT_NODE", &stub)]);
    assert_eq!(exit(&dev), Some(1), "{}", stderr(&dev));
    assert!(stderr(&dev).contains("is v20.0.0"), "{}", stderr(&dev));
}

#[test]
fn a_node_on_path_is_probed_and_an_old_one_is_refused() {
    let fixture = Fixture::new("path-old");
    fixture.stub("bin", "v18.19.1");
    let path = fixture.dir.join("bin").to_string_lossy().into_owned();
    let check = blastit(&fixture, "check", &[("PATH", &path)]);
    assert_eq!(exit(&check), Some(2), "{}", stderr(&check));
    assert!(stderr(&check).contains("is v18.19.1"), "{}", stderr(&check));
}

#[test]
fn a_relative_path_entry_is_never_searched() {
    // The stub is on the relative `PATH` entry `bin`. The probe would read it
    // through the working directory, not the directory the boot names, so the
    // entry is skipped and the host has no node.
    let fixture = Fixture::new("relative-path");
    fixture.stub("bin", "v22.1.0");
    let check = blastit(&fixture, "check", &[("PATH", "bin")]);
    assert_eq!(exit(&check), Some(2), "{}", stderr(&check));
    assert_line(
        &check,
        &format!(
            "{CHECK}no node found on PATH: install Node 22 or later (NodeSource packages it), or set BLASTIT_NODE to its path"
        ),
    );
}

#[test]
fn an_unexecutable_blastit_node_is_named_by_variable() {
    let fixture = Fixture::new("not-exec");
    let check = blastit(
        &fixture,
        "check",
        &[("BLASTIT_NODE", "/nonexistent/blastit-node/node")],
    );
    assert_eq!(exit(&check), Some(2), "{}", stderr(&check));
    assert_line(
        &check,
        &format!(
            "{CHECK}BLASTIT_NODE: /nonexistent/blastit-node/node does not exist or is not an executable file; point it at Node 22 or later"
        ),
    );
}

#[test]
fn a_node_22_or_later_passes_the_gate_and_the_view_is_forked_from_the_pins() {
    let fixture = Fixture::new("passes");
    fixture.built_project(Some("pnpm-lock.yaml"));
    for version in ["v22.1.0", "v24.0.0", "v26.14.0"] {
        let stub = fixture.stub(version, version);
        let stub = stub.to_string_lossy().into_owned();
        let check = blastit(&fixture, "check", &[("BLASTIT_NODE", &stub)]);
        assert_gate_passed(&check);

        // A shell stub is no `node`: it cannot be started from a descriptor and
        // never reports `READY`, so the boot probe (ADR-0018 point 5) refuses the
        // boot. That refusal is the proof the gate admitted the stub and stage 1
        // pinned the binary, the shim and the entry and forked the view from them;
        // `a_module_with_neither_handler_nor_default_...` (`e2e_node_exports.rs`)
        // and `e2e_node_dev.rs` serve on a real `node`.
        let dev = run_dev_for(&fixture, &[("BLASTIT_NODE", &stub)], Duration::from_secs(8));
        assert_gate_passed(&dev);
        assert_eq!(exit(&dev), Some(1), "{version}: {}", stderr(&dev));
        let out = format!("{}{}", String::from_utf8_lossy(&dev.stdout), stderr(&dev));
        assert!(
            out.contains("exec node") && out.contains("Node entry"),
            "{version}: the probe forks the view from the pinned stub and refuses it:\n{out}"
        );
    }
}

/// `ADR-0018` point 9: `check` runs pytest, and a Node file has no Python entrypoint
/// to run it. The one sentence says so, names only what works today, and exits `2`
/// with nothing run, where the pytest install hint used to be.
#[test]
fn check_on_a_node_file_says_it_ran_nothing_and_names_dev_not_a_pytest_install() {
    const SENTENCE: &str = "the check suite runs Python tests (pytest), but this app's entrypoint is Node, and Node has no test runner yet, so nothing ran: run blastit dev to serve it";
    let fixture = Fixture::new("check-node-no-pytest");
    fixture.built_project(Some("pnpm-lock.yaml"));
    let check = blastit(&fixture, "check", &[("BLASTIT_NODE", &fixture.node22())]);
    assert_eq!(exit(&check), Some(2), "{}", stderr(&check));
    assert!(check.stdout.is_empty(), "{}", stderr(&check));
    assert_line(&check, &format!("{CHECK}{SENTENCE}"));
    let text = stderr(&check);
    assert!(
        !text.contains("uv ") && !text.contains("pip") && !text.contains("install pytest"),
        "{text}"
    );
}

#[test]
fn a_missing_entry_is_refused_by_check_with_the_build_command() {
    let fixture = Fixture::new("missing-entry");
    fixture.file(
        "package.json",
        "{ \"scripts\": { \"build\": \"vite build\" } }",
        120,
    );
    fixture.file("pnpm-lock.yaml", "lock\n", 120);
    let check = blastit(&fixture, "check", &[("BLASTIT_NODE", &fixture.node22())]);
    assert_eq!(exit(&check), Some(2), "{}", stderr(&check));
    assert_line(
        &check,
        &format!("{CHECK}dist/server/handler.mjs is missing; run pnpm run build first"),
    );
}

#[test]
fn a_stale_entry_names_the_newer_source_and_the_build() {
    let fixture = Fixture::new("stale");
    fixture.file(
        "package.json",
        "{ \"scripts\": { \"build\": \"vite build\" } }",
        120,
    );
    fixture.file("package-lock.json", "lock\n", 120);
    fixture.file("dist/server/handler.mjs", "export {};\n", 60);
    fixture.file("src/routes/+page.ts", "export {};\n", 0);
    let check = blastit(&fixture, "check", &[("BLASTIT_NODE", &fixture.node22())]);
    assert_eq!(exit(&check), Some(2), "{}", stderr(&check));
    assert_line(
        &check,
        &format!(
            "{CHECK}dist/server/handler.mjs is older than src/routes/+page.ts; run npm run build first"
        ),
    );
}

#[test]
fn a_newer_vite_config_is_a_stale_build_too() {
    let fixture = Fixture::new("vite-config");
    fixture.file(
        "package.json",
        "{ \"scripts\": { \"build\": \"vite build\" } }",
        120,
    );
    fixture.file("yarn.lock", "lock\n", 120);
    fixture.file("vite.config.ts", "export default {};\n", 0);
    fixture.file("dist/server/handler.mjs", "export {};\n", 60);
    let check = blastit(&fixture, "check", &[("BLASTIT_NODE", &fixture.node22())]);
    assert_eq!(exit(&check), Some(2), "{}", stderr(&check));
    assert_line(
        &check,
        &format!(
            "{CHECK}dist/server/handler.mjs is older than vite.config.ts; run yarn build first"
        ),
    );
}

#[test]
fn a_symlinked_source_is_followed_for_freshness() {
    // The source is a link into a directory outside `src/`, and the target is the
    // newest thing in the project: following the link is what sees it.
    let fixture = Fixture::new("symlink");
    fixture.file(
        "package.json",
        "{ \"scripts\": { \"build\": \"vite build\" } }",
        120,
    );
    fixture.file("package-lock.json", "lock\n", 120);
    fixture.file("dist/server/handler.mjs", "export {};\n", 60);
    fixture.file("elsewhere/new.ts", "export {};\n", 0);
    blastit_testkit::fs::create_dirs(&fixture.dir.join("src")).expect("create src");
    symlink("../elsewhere/new.ts", fixture.dir.join("src/link.ts")).expect("link the source");
    let check = blastit(&fixture, "check", &[("BLASTIT_NODE", &fixture.node22())]);
    assert_eq!(exit(&check), Some(2), "{}", stderr(&check));
    assert_line(
        &check,
        &format!(
            "{CHECK}dist/server/handler.mjs is older than src/link.ts; run npm run build first"
        ),
    );
}

#[test]
fn an_unreadable_src_is_an_error_that_names_it() {
    let fixture = Fixture::new("unreadable-src");
    fixture.built_project(Some("package-lock.json"));
    let src = fixture.dir.join("src");
    fs::set_permissions(&src, fs::Permissions::from_mode(0o000)).expect("lock src");
    // A process that can read a mode-0 directory (root, or CAP_DAC_OVERRIDE in a user
    // namespace) cannot make `src` unreadable, so the refusal cannot be exercised there.
    let readable = fs::read_dir(&src).is_ok();
    if readable {
        fs::set_permissions(&src, fs::Permissions::from_mode(0o755)).expect("unlock src");
        panic!(
            "{} is readable through mode 0000: this process bypasses file permissions (root or \
             CAP_DAC_OVERRIDE), so the unreadable-src refusal cannot be tested; run the suite as \
             a non-root user",
            src.display()
        );
    }
    let check = blastit(&fixture, "check", &[("BLASTIT_NODE", &fixture.node22())]);
    fs::set_permissions(&src, fs::Permissions::from_mode(0o755)).expect("unlock src");
    assert_eq!(exit(&check), Some(2), "{}", stderr(&check));
    let text = stderr(&check);
    assert!(
        text.lines().any(
            |line| line.starts_with(&format!("{CHECK}src cannot be read ("))
                && line.ends_with("so blastit cannot tell whether the build is fresh")
        ),
        "{text}"
    );
}

#[test]
fn an_entry_that_is_not_a_file_is_refused() {
    let fixture = Fixture::new("entry-dir");
    blastit_testkit::fs::create_dirs(&fixture.dir.join("dist/server/handler.mjs"))
        .expect("make a directory");
    let check = blastit(&fixture, "check", &[("BLASTIT_NODE", &fixture.node22())]);
    assert_eq!(exit(&check), Some(2), "{}", stderr(&check));
    assert_line(
        &check,
        &format!("{CHECK}dist/server/handler.mjs is not a file; the entry is the built module"),
    );
}

#[test]
fn the_lockfile_picks_the_build_command() {
    for (lock, command) in [
        ("pnpm-lock.yaml", "pnpm run build"),
        ("yarn.lock", "yarn build"),
        ("bun.lock", "bun run build"),
        ("bun.lockb", "bun run build"),
        ("package-lock.json", "npm run build"),
    ] {
        let fixture = Fixture::new(&format!("lock-{lock}"));
        fixture.file(
            "package.json",
            "{ \"scripts\": { \"build\": \"vite build\" } }",
            120,
        );
        fixture.file(lock, "lock\n", 120);
        let check = blastit(&fixture, "check", &[("BLASTIT_NODE", &fixture.node22())]);
        assert_eq!(exit(&check), Some(2), "{lock}: {}", stderr(&check));
        assert_line(
            &check,
            &format!("{CHECK}dist/server/handler.mjs is missing; run {command} first"),
        );
    }
}

#[test]
fn a_dist_only_deploy_is_checked_for_existence_alone() {
    let fixture = Fixture::new("dist-only");
    fixture.file("dist/server/handler.mjs", "export {};\n", 0);
    let check = blastit(&fixture, "check", &[("BLASTIT_NODE", &fixture.node22())]);
    assert_gate_passed(&check);

    let absent = Fixture::new("dist-only-absent");
    let check = blastit(&absent, "check", &[("BLASTIT_NODE", &absent.node22())]);
    assert_eq!(exit(&check), Some(2), "{}", stderr(&check));
    assert_line(
        &check,
        &format!(
            "{CHECK}dist/server/handler.mjs is missing; add a package.json beside the Blastfile with a scripts.build that builds the entry"
        ),
    );
}

#[test]
fn zero_or_several_lockfiles_name_the_piece_to_fix() {
    let none = Fixture::new("no-lock");
    none.file(
        "package.json",
        "{ \"scripts\": { \"build\": \"vite build\" } }",
        120,
    );
    none.file("src/app.ts", "export {};\n", 0);
    none.file("dist/server/handler.mjs", "export {};\n", 60);
    let check = blastit(&none, "check", &[("BLASTIT_NODE", &none.node22())]);
    assert_eq!(exit(&check), Some(2), "{}", stderr(&check));
    assert_line(
        &check,
        &format!(
            "{CHECK}dist/server/handler.mjs is older than src/app.ts; add the lockfile your package manager writes (pnpm-lock.yaml, yarn.lock, bun.lock or package-lock.json) beside the Blastfile, so blastit can name the build"
        ),
    );

    let several = Fixture::new("two-locks");
    several.file(
        "package.json",
        "{ \"scripts\": { \"build\": \"vite build\" } }",
        140,
    );
    several.file("pnpm-lock.yaml", "lock\n", 120);
    several.file("package-lock.json", "lock\n", 130);
    several.file("dist/server/handler.mjs", "export {};\n", 240);
    let check = blastit(&several, "check", &[("BLASTIT_NODE", &several.node22())]);
    assert_eq!(exit(&check), Some(2), "{}", stderr(&check));
    assert_line(
        &check,
        &format!(
            "{CHECK}dist/server/handler.mjs is older than pnpm-lock.yaml; pnpm-lock.yaml and package-lock.json disagree on the build command: keep one lockfile beside the Blastfile"
        ),
    );
}

#[test]
fn a_package_json_without_scripts_build_is_named() {
    let fixture = Fixture::new("no-script");
    fixture.file(
        "package.json",
        "{ \"scripts\": { \"test\": \"vitest\" } }",
        120,
    );
    fixture.file("package-lock.json", "lock\n", 120);
    let check = blastit(&fixture, "check", &[("BLASTIT_NODE", &fixture.node22())]);
    assert_eq!(exit(&check), Some(2), "{}", stderr(&check));
    assert_line(
        &check,
        &format!(
            "{CHECK}dist/server/handler.mjs is missing; package.json has no scripts.build: add the script that writes the entry"
        ),
    );
}

#[test]
fn a_fresh_build_is_not_refused_by_the_build_check() {
    let fixture = Fixture::new("fresh");
    fixture.built_project(Some("package-lock.json"));
    let check = blastit(&fixture, "check", &[("BLASTIT_NODE", &fixture.node22())]);
    assert_gate_passed(&check);
    let text = stderr(&check);
    assert!(!text.contains("older than"), "{text}");
    assert!(!text.contains("is missing"), "{text}");
}

#[test]
fn check_admits_a_node_another_uid_can_write_without_a_line_about_the_binary() {
    // `R7`: the binary's rule is production's, and `check` boots no view, so a node
    // another uid can write passes with no line that names it, whatever its mode.
    // A writable shim or entry keeps its own advisory; this fixture has neither.
    let fixture = Fixture::new("writable-node");
    fixture.built_project(Some("pnpm-lock.yaml"));
    for mode in [0o775, 0o777, 0o757] {
        let node = fixture.stub(&format!("writable-{mode:o}"), "v22.1.0");
        fs::set_permissions(&node, fs::Permissions::from_mode(mode)).expect("chmod the stub");
        let shown = node.display().to_string();
        let check = blastit(&fixture, "check", &[("BLASTIT_NODE", &shown)]);
        assert_gate_passed(&check);
        let text = stderr(&check);
        assert!(
            !text.lines().any(|line| line.contains(&shown)),
            "mode {mode:o}: no line names the binary: {text}"
        );
    }
}

#[test]
fn dev_never_checks_the_prebuilt_entry_because_vite_builds_it() {
    // `dev` skips the freshness check, but not the pin: with no entry at all the
    // boot is refused by stage 1 when it pins the entry (`ADR-0018` §4), and the
    // refusal names the file. Vite's build for `dev` is #283.
    let fixture = Fixture::new("dev-no-entry");
    let dev = run_dev(&fixture, &[("BLASTIT_NODE", &fixture.node22())]);
    assert_eq!(exit(&dev), Some(1), "{}", stderr(&dev));
    let text = format!("{}{}", stderr(&dev), String::from_utf8_lossy(&dev.stdout));
    assert!(text.contains("dist/server/handler.mjs"), "{text}");
    assert!(
        !text.contains("is missing; run"),
        "dev does not run the build check: {text}"
    );
}

/// `#520`: Vite is installed beside a Blastfile of one view and no entry, but the project has
/// no `vite.config.*` and no `index.html`, so Vite has nothing to serve. The refusal names what
/// was found and what to add, and never a Python, `BLASTIT_APP` or WSGI sentence.
#[test]
fn a_vite_install_with_nothing_to_serve_names_the_missing_entry_not_the_app() {
    let fixture = Fixture::new("vite-nothing");
    fs::write(fixture.dir.join("Blastfile"), "view site \"/*\" {\n}\n").expect("the Blastfile");
    fixture.file(
        "node_modules/vite/package.json",
        "{ \"version\": \"8.4.1\" }\n",
        0,
    );
    let dev = run_dev(&fixture, &[("BLASTIT_NODE", &fixture.node22())]);
    assert_eq!(exit(&dev), Some(1), "{}", stderr(&dev));
    let line = "found Vite in node_modules beside the Blastfile, but there is no vite.config.* or \
                index.html for it to serve; add a vite.config.js (or an index.html), or name a \
                server file with entrypoint node \"<file>\"";
    assert_line(&dev, &format!("{DEV}{line}"));
    let text = format!("{}{}", stderr(&dev), String::from_utf8_lossy(&dev.stdout));
    for word in ["Python", "BLASTIT_APP", "WSGI"] {
        assert!(
            !text.contains(word),
            "{word} is named for a Vite project: {text}"
        );
    }
}

/// Whether a stdout line is the `ready` event: `<time> INFO  ready …`.
fn is_ready_event(line: &str) -> bool {
    let words: Vec<&str> = line.split_whitespace().collect();
    words.get(1) == Some(&"INFO") && words.get(2) == Some(&"ready")
}

/// Asserts that a `blastit dev` run reached its `ready` event, so the gate and the
/// pins passed for the `node` it was given (`ADR-0018` §4).
fn assert_ready(dev: &Output, label: &str) {
    let out = String::from_utf8_lossy(&dev.stdout);
    assert!(
        out.lines().any(is_ready_event),
        "{label}: no `ready` event:\n{out}{}",
        stderr(dev)
    );
}

/// `blastit dev` on a port the shared helper reserves, run until its `ready` event
/// and then stopped. A serving boot never exits by itself, so the wait is for the
/// event, and the stop is `SIGTERM` with a `SIGKILL` after [`STOP_GRACE`]. A boot
/// that never reaches `ready` returns what it wrote, so the caller's assertion names
/// it; a lost port is retried on a fresh one.
fn run_dev_until_ready(fixture: &Fixture, env: &[(&str, &str)], within: Duration) -> Output {
    boot_on_free_port(
        |port| {
            let mut process = command(fixture, &["dev", "--port", &port.to_string()], env);
            process.stdout(Stdio::piped()).stderr(Stdio::piped());
            let mut child = process.spawn().expect("run blastit dev");
            let out_lines = child::Lines::capture(child.stdout.take().expect("a piped stdout"));
            let err_lines = child::Lines::capture(child.stderr.take().expect("a piped stderr"));
            await_ready(&out_lines, within);
            let status = child::terminate(&mut child, STOP_GRACE).expect("stop blastit dev");
            out_lines.finish(STOP_GRACE);
            err_lines.finish(STOP_GRACE);
            Output {
                status,
                stdout: out_lines.bytes(),
                stderr: err_lines.bytes(),
            }
        },
        output_lost_the_port,
    )
}

/// Polls `lines` until a `ready` event is in it or `within` has passed, and says
/// whether it came. It never panics: the caller's assertion names a missing event.
fn await_ready(lines: &child::Lines, within: Duration) -> bool {
    let deadline = Instant::now() + within;
    loop {
        if lines.text().lines().any(is_ready_event) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The entry `dev` serves in the legs that run a real Node: the shape the quick
/// start documents, which the view can import and call.
const REAL_HANDLER: &str = "export default {\n  fetch: () => new Response(\"ready\", { headers: { \"content-type\": \"text/plain\" } }),\n};\n";

/// How long a `dev` leg may take to reach its `ready` event before it is stopped.
const DEV_WITHIN: Duration = Duration::from_secs(20);

/// How long a stopped `dev` boot may take to exit after `SIGTERM`, before it is killed.
const STOP_GRACE: Duration = Duration::from_secs(15);

/// The real Node the `dev` legs run, as the path the link forms point at: `BLASTIT_NODE`,
/// else the newest nvm install of the lowest tested major that has one, else `node` on
/// `PATH` (the order `common/node_boot.rs` uses). The file is canonicalised, so the leg
/// names the binary it runs. Panics when there is no Node 22 or newer (fail closed).
fn real_node() -> PathBuf {
    let found = std::env::var_os("BLASTIT_NODE")
        .map(PathBuf::from)
        .or_else(nvm_node)
        .or_else(node_on_path)
        .unwrap_or_else(|| {
            panic!(
                "no Node 22 or newer for the legs: set BLASTIT_NODE to a Node 22+ binary, or \
                 install Node 22, 24 and 26 with nvm (`nvm install 22 && nvm install 24 && nvm install 26`)"
            )
        });
    let path =
        fs::canonicalize(&found).unwrap_or_else(|err| panic!("resolve {}: {err}", found.display()));
    let output = Command::new(&path)
        .arg("--version")
        .output()
        .unwrap_or_else(|err| panic!("run {} --version: {err}", path.display()));
    let version = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let major = version
        .strip_prefix('v')
        .and_then(|rest| rest.split('.').next())
        .and_then(|major| major.parse::<u32>().ok());
    assert!(
        major.is_some_and(|major| major >= 22),
        "{} reports {version:?}; the legs need Node 22 or newer",
        path.display()
    );
    path
}

fn nvm_node() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    let root = Path::new(&home).join(".nvm/versions/node");
    [22, 24, 26]
        .into_iter()
        .find_map(|major| newest_nvm_install(&root, major))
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

/// `target` written relative to the directory `from`; both are absolute and canonical.
fn relative_from(from: &Path, target: &Path) -> PathBuf {
    let from: Vec<_> = from.components().collect();
    let target: Vec<_> = target.components().collect();
    let common = from.iter().zip(&target).take_while(|(a, b)| a == b).count();
    let mut relative = PathBuf::new();
    for _ in common..from.len() {
        relative.push("..");
    }
    for part in &target[common..] {
        relative.push(part);
    }
    relative
}

/// The three forms a `node` link takes, each naming `target`: absolute, relative to
/// its own directory, and a chain of two links. Each lives under `under/`, and the
/// directory a form's `node` sits in is the `PATH` entry for that form.
fn node_links(fixture: &Fixture, under: &str, target: &Path) -> Vec<(&'static str, PathBuf)> {
    let target = fs::canonicalize(target).expect("the node to link");
    let absolute = fixture.link(&format!("{under}/absolute/node"), &target);
    let relative_dir = fixture.dir.join(format!("{under}/relative"));
    blastit_testkit::fs::create_dirs(&relative_dir).expect("create the link directory");
    let relative_dir = fs::canonicalize(&relative_dir).expect("the link directory");
    let relative = fixture.link(
        &format!("{under}/relative/node"),
        &relative_from(&relative_dir, &target),
    );
    let inner = fixture.link(&format!("{under}/chain/b/node"), &target);
    let chain = fixture.link(&format!("{under}/chain/a/node"), &inner);
    vec![
        ("absolute", absolute),
        ("relative", relative),
        ("chain", chain),
    ]
}

/// The directory a link form's `node` sits in, as a `PATH` entry.
fn link_dir(link: &Path) -> String {
    link.parent()
        .expect("a directory")
        .to_string_lossy()
        .into_owned()
}

#[test]
fn a_symlinked_node_on_path_boots_in_check_and_dev() {
    // Debian alternatives and NodeSource put `node` on `PATH` as a link. The boot
    // follows it once and judges, pins and runs the real file, so the link is never
    // what a view opens (`ADR-0018` §4, `#394`). `check` probes a stub; `dev` runs a
    // real Node, which the view executes by descriptor.
    let fixture = Fixture::new("symlink-path");
    fixture.built_project(Some("pnpm-lock.yaml"));
    let stub = fixture.stub("stub", "v22.1.0");
    for (_, link) in node_links(&fixture, "stub-path", &stub) {
        let check = blastit(&fixture, "check", &[("PATH", &link_dir(&link))]);
        assert_gate_passed(&check);
    }
    fixture.file("dist/server/handler.mjs", REAL_HANDLER, 0);
    let node = real_node();
    for (label, link) in node_links(&fixture, "node-path", &node) {
        let dev = run_dev_until_ready(&fixture, &[("PATH", &link_dir(&link))], DEV_WITHIN);
        assert_gate_passed(&dev);
        assert_ready(&dev, label);
    }
}

#[test]
fn a_symlinked_blastit_node_boots_in_check_and_dev() {
    let fixture = Fixture::new("symlink-env");
    fixture.built_project(Some("pnpm-lock.yaml"));
    let stub = fixture.stub("stub", "v22.1.0");
    for (_, link) in node_links(&fixture, "stub-env", &stub) {
        let shown = link.to_string_lossy().into_owned();
        let check = blastit(&fixture, "check", &[("BLASTIT_NODE", &shown)]);
        assert_gate_passed(&check);
    }
    fixture.file("dist/server/handler.mjs", REAL_HANDLER, 0);
    let node = real_node();
    for (label, link) in node_links(&fixture, "node-env", &node) {
        let shown = link.to_string_lossy().into_owned();
        let dev = run_dev_until_ready(&fixture, &[("BLASTIT_NODE", &shown)], DEV_WITHIN);
        assert_gate_passed(&dev);
        assert_ready(&dev, label);
    }
}

#[test]
fn a_dangling_node_link_is_refused_by_name_and_never_panics() {
    let fixture = Fixture::new("dangling");
    let gone = fixture.dir.join("gone/node");
    let link = fixture.link("dangling/node", &gone);
    let shown = link.to_string_lossy().into_owned();

    let check = blastit(&fixture, "check", &[("BLASTIT_NODE", &shown)]);
    assert_eq!(exit(&check), Some(2), "{}", stderr(&check));
    assert_line(
        &check,
        &format!(
            "{CHECK}BLASTIT_NODE: {shown} does not exist or is not an executable file; point it at Node 22 or later"
        ),
    );
    assert!(!stderr(&check).contains("panicked"), "{}", stderr(&check));

    let dev = run_dev(&fixture, &[("BLASTIT_NODE", &shown)]);
    assert_eq!(exit(&dev), Some(1), "{}", stderr(&dev));
    assert!(!stderr(&dev).contains("panicked"), "{}", stderr(&dev));

    // On `PATH` the refusal says the link is dangling and what it names.
    let dir = link
        .parent()
        .expect("a directory")
        .to_string_lossy()
        .into_owned();
    let check = blastit(&fixture, "check", &[("PATH", &dir)]);
    assert_eq!(exit(&check), Some(2), "{}", stderr(&check));
    assert_line(
        &check,
        &format!(
            "{CHECK}no node found on PATH: {shown} is a dangling symbolic link to {}; install Node 22 or later (NodeSource packages it), or set BLASTIT_NODE to its path",
            gone.display()
        ),
    );
    assert!(!stderr(&check).contains("panicked"), "{}", stderr(&check));
}

#[test]
fn a_symlinked_entry_is_admitted_by_check_as_its_target_is() {
    // `#394`: the link is this uid's and names a fresh file, so the owner rule admits
    // it, and the freshness check follows it as it follows any entry.
    let fixture = Fixture::new("symlinked-entry");
    fixture.file(
        "package.json",
        "{ \"scripts\": { \"build\": \"vite build\" } }",
        120,
    );
    fixture.file("pnpm-lock.yaml", "lock\n", 120);
    fixture.file("src/routes/+page.ts", "export {};\n", 120);
    fixture.file("dist/server/real.mjs", "export const handler = 1;\n", 0);
    symlink("real.mjs", fixture.dir.join("dist/server/handler.mjs")).expect("link the entry");
    let check = blastit(&fixture, "check", &[("BLASTIT_NODE", &fixture.node22())]);
    assert_gate_passed(&check);
    assert!(
        !stderr(&check).contains("symbolic link"),
        "{}",
        stderr(&check)
    );
}
