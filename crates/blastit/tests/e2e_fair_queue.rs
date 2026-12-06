//! The fair-queuing settings through the real `blastit dev` binary (S4).
//!
//! `BLASTIT_FQ_BURST` is retired: a boot that still sets it ignores it silently
//! (`e2e_config_removed.rs` pins that for every retired knob). `BLASTIT_FQ_QUANTUM`
//! is the knob that replaces it. A value below a millisecond is read as one
//! millisecond, and a quantum too small for the debt ceiling is raised, each
//! with a warning at boot.
//!
//! Each case boots a static-only project, waits until the boot announces
//! `ready`, and reads what the boot wrote. The boot is a configuration check, so it is
//! stopped once it serves.

#![allow(clippy::unwrap_used, clippy::expect_used)]
#![cfg(feature = "static")]

/// The facade the boot is started with (`common/boot.rs`).
#[path = "common/boot.rs"]
#[expect(dead_code, reason = "this suite uses a subset of the boot facade")]
mod boot;
/// Handing a scrubbed spawn the variables the run needs.
#[path = "common/exec.rs"]
#[allow(dead_code)]
mod exec;
#[path = "common/ports.rs"]
mod ports;
#[path = "common/project.rs"]
mod project;
/// The wire reader the facade's requests go through (`common/views.rs`).
#[path = "common/views.rs"]
#[expect(
    dead_code,
    reason = "this suite makes no requests; the facade's boot reads only the ready line"
)]
mod views;

use ports::{boot_on_free_port, lost_the_port};

use std::time::Duration;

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

/// One boot on `port`: `Ok` with what it wrote before it announced `ready`, or `Err`
/// with what it wrote when it exited first.
fn serve_on(project: &Project, port: u16, extra: &[(&str, &str)]) -> Result<String, String> {
    let mut command = boot::BootCommand::new(BINARY)
        .dir(&project.dir)
        .args(&["dev", "--no-reload", "--port", &port.to_string()])
        .inherit(&["LD_LIBRARY_PATH", "HOME", "TMPDIR", "PATH"])
        .env("BLASTIT_MEM_HIGH_WATERMARK", "100")
        .env("BLASTIT_FAIR_QUEUING", "on");
    for (name, value) in extra {
        command = command.env(name, value);
    }
    let mut running = command.spawn(port);

    // Ready is the child's own line, not a connect: a foreign listener on the
    // port would accept one while this boot exits on EADDRINUSE.
    running.wait_event("ready", BOOT_TIMEOUT)?;
    running.terminate();
    Ok(running.stdout_text() + &running.stderr_text())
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
