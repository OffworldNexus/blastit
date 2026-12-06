//! The fair-queuing settings through the real `blastit dev` binary (S4).
//!
//! `BLASTIT_FQ_BURST` is retired: a boot that still sets it ignores it silently
//! (`e2e_config_removed.rs` pins that for every retired knob). `BLASTIT_FQ_QUANTUM`
//! is the knob that replaces it. A value below a millisecond is read as one
//! millisecond, and a quantum too small for the debt ceiling is raised, each
//! with a warning at boot.
//!
//! Each case boots a static-only project, waits until the boot announces
//! `ready`, and reads what the boot wrote. The boot is a configuration check, so it is killed
//! once it serves.

#![allow(clippy::unwrap_used, clippy::expect_used)]
#![cfg(feature = "static")]

/// Handing a scrubbed spawn the variables the run needs.
#[path = "common/exec.rs"]
#[allow(dead_code)]
mod exec;
#[path = "common/ports.rs"]
mod ports;
#[path = "common/project.rs"]
mod project;

use blastit_testkit::{child, wait};
use ports::{boot_on_free_port, lost_the_port};

use std::fs::{self, File};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use project::Project;

/// The binary cargo built for this suite.
const BINARY: &str = env!("CARGO_BIN_EXE_blastit");

/// How long a boot may take to start answering.
const BOOT_TIMEOUT: Duration = Duration::from_secs(30);

/// One static mount: the boot needs no interpreter and no view.
const BLASTFILE: &str = "static \"/\" {\n  root \"public\"\n}\n";

/// Boots `blastit dev` with `extra` in its environment, waits until it answers,
/// and returns everything it wrote on stdout and stderr up to then. A boot that
/// lost its port to another process is retried on a fresh one.
fn boot(tag: &str, extra: &[(&str, &str)]) -> String {
    let project = Project::new(tag);
    project.write("Blastfile", BLASTFILE);
    project.write("public/index.html", "ok\n");
    let served = boot_on_free_port(
        |port| serve_on(&project, port, extra),
        |booted: &Result<String, String>| booted.as_ref().is_err_and(|text| lost_the_port(text)),
    );
    served.unwrap_or_else(|text| panic!("{text}"))
}

/// One boot on `port`: `Ok` with what it wrote before it answered, or `Err` with
/// what it wrote when it exited first.
fn serve_on(project: &Project, port: u16, extra: &[(&str, &str)]) -> Result<String, String> {
    let stdout = project.path("stdout.txt");
    let stderr = project.path("stderr.txt");

    let mut command = Command::new(BINARY);
    command
        .arg("dev")
        .arg("--no-reload")
        .arg("--port")
        .arg(port.to_string())
        .current_dir(&project.dir)
        .env_clear()
        .env("BLASTIT_MEM_HIGH_WATERMARK", "100")
        .env("BLASTIT_FAIR_QUEUING", "on")
        .stdin(Stdio::null())
        .stdout(File::create(&stdout).expect("the stdout capture"))
        .stderr(File::create(&stderr).expect("the stderr capture"));
    exec::inherit(&mut command, &["LD_LIBRARY_PATH", "HOME", "TMPDIR", "PATH"]);
    for (name, value) in extra {
        command.env(name, value);
    }
    let mut child = command.spawn().expect("spawn `blastit dev`");

    // Ready is the child's own line, not a connect: a foreign listener on the
    // port would accept one while this boot exits on EADDRINUSE.
    let deadline = Instant::now() + BOOT_TIMEOUT;
    while !announced_ready(&stdout, &stderr) {
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!(
                "blastit dev exited before ready ({status}): {}{}",
                read(&stdout),
                read(&stderr)
            ));
        }
        assert!(
            Instant::now() < deadline,
            "blastit dev was not ready on port {port}"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    let _ = child.kill();
    let _ = child::wait_or_kill(&mut child, wait::PATIENCE);
    Ok(format!("{}{}", read(&stdout), read(&stderr)))
}

/// What a capture file holds, or nothing when it does not exist yet.
fn read(path: &std::path::Path) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

/// Whether a boot has printed `ready` on either capture, in JSON or pretty form.
fn announced_ready(stdout: &std::path::Path, stderr: &std::path::Path) -> bool {
    [stdout, stderr].into_iter().any(|path| {
        let text = read(path);
        text.contains("\"event\":\"ready\"") || text.contains("INFO  ready")
    })
}

#[test]
fn a_zero_quantum_is_still_floored_with_a_retired_fq_burst_set() {
    let text = boot(
        "fq-retired-and-floor",
        &[("BLASTIT_FQ_BURST", "50ms"), ("BLASTIT_FQ_QUANTUM", "0ms")],
    );
    assert!(
        text.contains("BLASTIT_FQ_QUANTUM is shorter than 1ms"),
        "a zero quantum must be read as the floor, with a warning:\n{text}"
    );
}

#[test]
fn a_sane_fq_quantum_draws_no_quantum_warning() {
    let text = boot("fq-quantum-sane", &[("BLASTIT_FQ_QUANTUM", "5ms")]);
    assert!(
        !text.contains("BLASTIT_FQ_QUANTUM is shorter")
            && !text.contains("BLASTIT_FQ_QUANTUM is too small"),
        "a 5 ms quantum is above the floor and the debt ceiling allows it:\n{text}"
    );
}

#[test]
fn a_quantum_too_small_for_the_debt_ceiling_is_raised_and_says_so() {
    // 60 s of debt at 1 ms is 60 000 rounds, over the 10 000 the queue allows.
    let text = boot(
        "fq-quantum-raised",
        &[
            ("BLASTIT_FQ_MAX_DEBT", "60s"),
            ("BLASTIT_FQ_QUANTUM", "1ms"),
        ],
    );
    assert!(
        text.contains("BLASTIT_FQ_QUANTUM is too small for BLASTIT_FQ_MAX_DEBT"),
        "a quantum that needs more than 10 000 rounds per debt must be raised:\n{text}"
    );
}
