//! The CLI harness `e2e_check_fmt` drives: one clean environment, and one run.
//!
//! It lives here so the suite file is the §5 cases and their fixtures: every
//! helper is a real process invocation. `command` and `run_bounded` are the two
//! names the protected `critical_check_*` suites import from this module, so they
//! stay here; the `dev` boot `e2e_check_fmt` needs is `common/boot.rs`'s.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use blastit_testkit::child;
use serde_json::Value;

use crate::check_suite;
use crate::exec;
use crate::pg_upstream::PgUpstream;
use crate::project::Project;

/// The binary cargo built for this suite.
pub const BINARY: &str = env!("CARGO_BIN_EXE_blastit");

/// The `blastit dev` environment that keeps a host's free memory out of a
/// static case.
pub const DEV_ENV: &[(&str, &str)] = &[("BLASTIT_MEM_HIGH_WATERMARK", "100")];

/// A command for the real binary in `dir`, with exactly `env` added to a clean
/// environment plus the loader variables the embedded build needs.
pub fn command(binary: &Path, dir: &Path, arguments: &[&str], env: &[(&str, &str)]) -> Command {
    let mut command = Command::new(binary);
    command
        .args(arguments)
        .env_clear()
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    exec::inherit(&mut command, &["LD_LIBRARY_PATH", "PYTHONHOME"]);
    for (name, value) in env {
        command.env(name, value);
    }
    command
}

/// One run of the suite's own binary.
pub fn run(dir: &Path, arguments: &[&str], env: &[(&str, &str)]) -> Output {
    exec::output(&mut command(Path::new(BINARY), dir, arguments, env))
        .expect("run the blastit binary")
}

/// Runs `blastit`, failing instead of hanging when it does not exit.
pub fn run_bounded(dir: &Path, arguments: &[&str], env: &[(&str, &str)]) -> Output {
    let mut child = exec::spawn(&mut command(Path::new(BINARY), dir, arguments, env))
        .expect("spawn the blastit binary");
    let collected = child::collect(&mut child, Duration::from_secs(20));
    let Some(status) = collected.status else {
        panic!("`blastit {}` did not exit within 20s", arguments.join(" "));
    };
    Output {
        status,
        stdout: collected.stdout,
        stderr: collected.stderr,
    }
}

pub fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

pub fn stderr(output: &Output) -> String {
    text(&output.stderr)
}

pub fn document(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "stdout is not one JSON document ({error}): {:?} / stderr: {}",
            text(&output.stdout),
            stderr(output)
        )
    })
}

/// A fresh project with a `tmp` directory `check` uses as its `TMPDIR`.
pub fn project(tag: &str) -> Project {
    let project = Project::new(tag);
    blastit_testkit::fs::create_dirs(&project.path("tmp")).expect("the fixture TMPDIR");
    project
}

/// A scriptable suite in `project`, returning the shim `BLASTIT_PYTHON` names.
pub fn suite(project: &Project, manifest: &str, spec: Value) -> PathBuf {
    check_suite::fixture(&project.dir, manifest, &spec)
}

/// The PostgreSQL URL `check` hands dbproxy and the suite.
pub fn pg_url(server: &PgUpstream) -> String {
    format!(
        "postgresql://real-user:s3cr3t@127.0.0.1:{}/app?sslmode=disable",
        server.port()
    )
}

/// The child environment of a store-less `check` fixture.
pub fn env_of<'a>(shim: &'a Path, tmp: &'a Path) -> [(&'a str, &'a str); 2] {
    [
        ("BLASTIT_PYTHON", shim.to_str().expect("a UTF-8 shim path")),
        ("TMPDIR", tmp.to_str().expect("a UTF-8 fixture path")),
    ]
}

/// The child environment of a `check` fixture with a PostgreSQL peer.
pub fn env_pg<'a>(shim: &'a Path, tmp: &'a Path, url: &'a str) -> [(&'a str, &'a str); 3] {
    [
        ("BLASTIT_PYTHON", shim.to_str().expect("a UTF-8 shim path")),
        ("DATABASE_URL", url),
        ("TMPDIR", tmp.to_str().expect("a UTF-8 fixture path")),
    ]
}

/// A `static` file whose `public/` holds one page.
pub fn write_static_root(dir: &Path) {
    blastit_testkit::fs::create_dirs(&dir.join("public")).expect("the static root");
    std::fs::write(dir.join("public/index.html"), "<h1>static</h1>\n").expect("the index");
}
