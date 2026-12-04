#![allow(clippy::unwrap_used, clippy::expect_used)]
//! `TESTING_PLAN.md` §3 — a path swapped while the handoff waits out a busy shim
//! never runs a program that verification did not check.
//!
//! The shim is verified, then refused with `ETXTBSY` because a forked child holds
//! its write descriptor. While the binary is retrying (seen in its sleep), a
//! different program that would have FAILED verification (mode `0777`) is renamed
//! over the shim's path, and the holder is released. The retry must not run it.

#[path = "common/exec.rs"]
#[allow(dead_code)]
mod exec;
#[path = "common/held_shim.rs"]
mod held_shim;
#[path = "common/project.rs"]
#[allow(dead_code)]
mod project;

use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};
use std::time::Duration;

use held_shim::hold_shim_open;
use project::Project;

const BINARY: &str = env!("CARGO_BIN_EXE_blastit");

#[test]
fn a_path_swapped_during_the_busy_retry_never_runs() {
    let project = Project::new("swap-busy");
    let shim = project.path(".venv/bin/blastit");
    std::fs::create_dir_all(shim.parent().expect("the shim's directory")).expect("venv bin");
    let ran = project.path("verified-ran.txt");
    let swapped = project.path("swapped-ran.txt");
    let holder = hold_shim_open(
        &shim,
        &format!("#!/bin/sh\n: > '{}'\n", ran.display()),
        None,
    );
    // A program verification would have refused (`0777`: another user could have
    // written it), staged next to the shim.
    let evil = project.path(".venv/bin/evil");
    exec::write_executable(&evil, format!("#!/bin/sh\n: > '{}'\n", swapped.display()));
    std::fs::set_permissions(&evil, std::fs::Permissions::from_mode(0o777)).expect("mode 0777");

    let mut child = Command::new(BINARY)
        .arg("fmt")
        .current_dir(&project.dir)
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/local/bin")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn the blastit binary");
    let retrying = exec::wait_until_sleeping(&mut child, Duration::from_secs(10));
    // Swap in the retry window, then release the holder so the retry can exec.
    std::fs::rename(&evil, &shim).expect("swap the path");
    drop(holder);
    let output = child.wait_with_output().expect("wait for the binary");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(retrying, "the handoff never retried; stderr: {stderr}");
    assert!(
        !swapped.exists(),
        "a program swapped in during the retry ran although verification never saw it; \
         stderr: {stderr}"
    );
}
