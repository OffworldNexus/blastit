//! The retired and development-only settings, through the real `blastit` binary
//! (D5, `R8`).
//!
//! `BLASTIT_TRUST_FORWARDED` refuses a boot that sets it at all, in `dev` and
//! `check`; the production leg needs uid 0 and lives in `e2e_prod_refusals.rs`.
//! The fair-queuing knobs that were removed, and the retired `BLASTIT_FQ_BURST`,
//! are ignored: a boot that sets them starts on the built-in values and never
//! names them. `BLASTIT_PHP_SHIM_DIR` is read by `dev` and `check`, and a relative
//! value is refused there.
//!
//! A refusal is a process that exits at once; a served boot is killed once it
//! answers, as `e2e_fair_queue.rs` does.

#![allow(clippy::unwrap_used, clippy::expect_used)]

/// Handing a scrubbed spawn the variables the run needs.
#[path = "common/exec.rs"]
#[allow(dead_code)]
mod exec;
#[path = "common/ports.rs"]
mod ports;
#[path = "common/project.rs"]
mod project;
#[path = "common/retired.rs"]
mod retired;

use ports::{boot_on_free_port, free_port, lost_the_port};
use project::Project;
use retired::{PHP_SHIM_DIR_REFUSAL, RETIRED_FQ, TRUST_FORWARDED_REFUSAL};

use std::fs::{self, File};
use std::net::TcpStream;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The binary cargo built for this suite.
const BINARY: &str = env!("CARGO_BIN_EXE_blastit");

/// How long a boot may take to answer, or a refusal to exit.
const BOOT_TIMEOUT: Duration = Duration::from_secs(30);

/// One static mount: no interpreter and no view is needed to boot.
const BLASTFILE: &str = "static \"/\" {\n  root \"public\"\n}\n";

/// A project with the static Blastfile, so the only refusal a case can get is the
/// one it is testing.
fn project(tag: &str) -> Project {
    let project = Project::new(tag);
    project.write("Blastfile", BLASTFILE);
    project.write("public/index.html", "ok\n");
    project
}

/// The command for `blastit <args>` in `project`, with a clean environment, the
/// capture files it writes to, and `env` on top.
fn command(project: &Project, args: &[&str], env: &[(&str, &str)]) -> Command {
    let mut command = Command::new(BINARY);
    command
        .args(args)
        .current_dir(&project.dir)
        .env_clear()
        .env("BLASTIT_MEM_HIGH_WATERMARK", "100")
        .stdin(Stdio::null())
        .stdout(File::create(project.path("stdout.txt")).expect("the stdout capture"))
        .stderr(File::create(project.path("stderr.txt")).expect("the stderr capture"));
    exec::inherit(&mut command, &["LD_LIBRARY_PATH", "HOME", "TMPDIR", "PATH"]);
    for (name, value) in env {
        command.env(name, value);
    }
    command
}

/// What the last process in `project` wrote on one of its streams.
fn captured(project: &Project, name: &str) -> String {
    fs::read_to_string(project.path(name)).unwrap_or_default()
}

/// Runs `blastit <args>` until it exits, and returns how it ended. A process that
/// is still running at the bound is killed and the case fails: a refusal exits.
fn refusal(
    project: &Project,
    args: &[&str],
    env: &[(&str, &str)],
) -> (Option<i32>, String, String) {
    let mut child = command(project, args, env).spawn().expect("spawn blastit");
    let deadline = Instant::now() + BOOT_TIMEOUT;
    loop {
        if let Some(status) = child.try_wait().expect("the child's exit status") {
            return (
                status.code(),
                captured(project, "stdout.txt"),
                captured(project, "stderr.txt"),
            );
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("blastit {args:?} did not refuse {env:?}: it kept running");
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Boots `blastit dev` until it answers, kills it, and returns what it wrote
/// before it answered. A boot that lost its port to another process is retried
/// on a fresh one; any other boot that exits first fails the case.
fn served(project: &Project, env: &[(&str, &str)]) -> String {
    let booted = boot_on_free_port(
        |port| serve_on(project, env, port),
        |booted: &Result<String, String>| booted.as_ref().is_err_and(|text| lost_the_port(text)),
    );
    booted.unwrap_or_else(|text| panic!("blastit dev exited before serving: {text}"))
}

/// One boot on `port`: `Ok` with what it wrote before it answered, or `Err` with
/// everything it wrote when it exited first.
fn serve_on(project: &Project, env: &[(&str, &str)], port: u16) -> Result<String, String> {
    let port_text = port.to_string();
    let mut child = command(project, &["dev", "--port", &port_text, "--no-reload"], env)
        .spawn()
        .expect("spawn blastit dev");
    let deadline = Instant::now() + BOOT_TIMEOUT;
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!(
                "({status}) {}{}",
                captured(project, "stdout.txt"),
                captured(project, "stderr.txt")
            ));
        }
        assert!(
            Instant::now() < deadline,
            "blastit dev did not answer on port {port}"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    let _ = child.kill();
    let _ = child.wait();
    Ok(format!(
        "{}{}",
        captured(project, "stdout.txt"),
        captured(project, "stderr.txt")
    ))
}

#[test]
fn trust_forwarded_refuses_dev_with_one_line() {
    let project = project("trust-dev");
    // The refusal exits before anything binds, so the port is only the argv's.
    let port = free_port().to_string();
    let (code, stdout, stderr) = refusal(
        &project,
        &["dev", "--port", &port],
        &[("BLASTIT_TRUST_FORWARDED", "1")],
    );
    assert_eq!(code, Some(1), "stdout={stdout:?} stderr={stderr:?}");
    assert_eq!(stdout, "", "a startup refusal writes nothing on stdout");
    assert!(
        stderr.contains(TRUST_FORWARDED_REFUSAL),
        "the refusal names the replacement: {stderr}"
    );
    assert_eq!(
        stderr
            .lines()
            .filter(|line| !line.trim().is_empty())
            .count(),
        1,
        "the refusal is one line: {stderr}"
    );
}

#[test]
fn trust_forwarded_refuses_check_with_exit_two() {
    let project = project("trust-check");
    let (code, stdout, stderr) = refusal(&project, &["check"], &[("BLASTIT_TRUST_FORWARDED", "1")]);
    assert_eq!(code, Some(2), "stdout={stdout:?} stderr={stderr:?}");
    assert!(
        format!("{stdout}{stderr}").contains(TRUST_FORWARDED_REFUSAL),
        "check names the replacement: stdout={stdout:?} stderr={stderr:?}"
    );
}

#[test]
fn the_retired_fq_knobs_are_ignored_and_a_boot_that_sets_them_still_serves() {
    let project = project("fq-retired");
    let mut env = vec![("BLASTIT_FAIR_QUEUING", "on")];
    env.extend_from_slice(RETIRED_FQ);
    let text = served(&project, &env);
    assert!(
        !text.contains("BLASTIT_FQ_"),
        "a retired knob is ignored with no warning, so no boot line names it:\n{text}"
    );
}

#[test]
fn a_relative_php_shim_dir_refuses_dev_and_check() {
    let project = project("shim-relative");
    let env = [("BLASTIT_PHP_SHIM_DIR", "shims")];
    // The refusal exits before anything binds, so the port is only the argv's.
    let port = free_port().to_string();
    let (code, stdout, stderr) = refusal(&project, &["dev", "--port", &port], &env);
    assert_eq!(code, Some(1), "stdout={stdout:?} stderr={stderr:?}");
    assert!(
        stderr.contains(PHP_SHIM_DIR_REFUSAL),
        "dev names the rule: {stderr}"
    );

    let (code, stdout, stderr) = refusal(&project, &["check"], &env);
    assert_eq!(code, Some(2), "stdout={stdout:?} stderr={stderr:?}");
    assert!(
        format!("{stdout}{stderr}").contains(PHP_SHIM_DIR_REFUSAL),
        "check names the rule: stdout={stdout:?} stderr={stderr:?}"
    );
}
