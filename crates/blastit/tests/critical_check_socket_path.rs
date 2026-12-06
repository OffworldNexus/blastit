//! `blastit check` on a machine whose `TMPDIR` is deep: the postgres proxy
//! socket must still bind, and the short directory that holds it must not
//! outlive the run.
//!
//! This is the CI completeness gate of `TESTING_PLAN.md` §5 (`blastit check`),
//! driven through the real binary and a real PostgreSQL v3 peer.
//!
//! An `AF_UNIX` path is limited to 108 bytes (`SUN_LEN`, trailing NUL included).
//! The socket lives at `<runtime root>/pg/.s.PGSQL.<port>`, so a deep `TMPDIR`
//! (a CI checkout that points `TMPDIR` inside itself, a macOS `/var/folders/...`)
//! used to end `check` with `path must be shorter than SUN_LEN`. Now only the
//! socket directory moves: it is a short private `0700` directory under `/tmp`
//! that the run removes on exit, and the rest of the run stays under `TMPDIR`.
//!
//! `SUN_PATH_MAX` below duplicates the crate-private constant in `sockpath`:
//! an integration test cannot see a crate-private item, so the value is written
//! out here and kept equal by hand.
#![cfg(all(feature = "static", feature = "python"))]
#![allow(clippy::unwrap_used, clippy::expect_used, dead_code)]

use std::path::Path;

use blastit_testkit::{child, wait};
use serde_json::json;

#[path = "common/check_cli.rs"]
mod check_cli;
#[path = "common/check_suite.rs"]
mod check_suite;
#[path = "common/exec.rs"]
#[allow(dead_code)]
mod exec;
#[path = "common/pg_upstream.rs"]
#[allow(dead_code)]
mod pg_upstream;
#[path = "common/ports.rs"]
mod ports;
#[path = "common/project.rs"]
mod project;

use check_cli::{BINARY, command, env_pg, pg_url, project, stderr, suite, text};
use pg_upstream::PgUpstream;

/// The longest `AF_UNIX` path the kernel accepts, NUL excluded.
const SUN_PATH_MAX: usize = 107;

const MANIFEST: &str = "\
postgres $DATABASE_URL

view shop GET \"/shop/*\" {
    postgres {
        query 'SELECT \"p\".\"id\" FROM \"p\" WHERE \"p\".\"id\" = $?'
    }
}
";

/// A `TMPDIR` under `project` whose own path is longer than `SUN_PATH_MAX`.
fn long_tmpdir(project: &project::Project) -> std::path::PathBuf {
    let mut dir = project.path("tmp");
    while dir.as_os_str().len() <= SUN_PATH_MAX + 8 {
        dir = dir.join("a-deliberately-long-directory-name");
    }
    blastit_testkit::fs::create_dirs(&dir).expect("the long TMPDIR");
    dir
}

/// A `TMPDIR` of 108+ bytes does not stop a clean `postgresql` suite: the
/// socket directory moves somewhere short, the report is the usual clean one,
/// and that directory is gone once the binary has exited.
#[test]
fn a_long_tmpdir_does_not_break_the_postgres_socket() {
    let project = project("long-tmp");
    let server = PgUpstream::start();
    let shim = suite(
        &project,
        MANIFEST,
        json!({
            "http": [{"method": "GET", "path": "/shop/7"}],
            "push": [{"op": "push_routed", "route": "shop"}],
            "sql": ["SELECT \"p\".\"id\" FROM \"p\" WHERE \"p\".\"id\" = $1"],
        }),
    );
    let url = pg_url(&server);
    let tmp = long_tmpdir(&project);
    assert!(tmp.as_os_str().len() > SUN_PATH_MAX, "{}", tmp.display());
    let env = env_pg(&shim, &tmp, &url);

    let mut child = command(Path::new(BINARY), &project.dir, &["check"], &env)
        .spawn()
        .expect("spawn the blastit binary");
    let pid = child.id();
    let output = child::output(&mut child, wait::PATIENCE);

    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout:\n{}\nstderr:\n{}",
        text(&output.stdout),
        stderr(&output)
    );
    assert_eq!(
        text(&output.stdout),
        "blastit check: 1 request, 1 statement, 1/1 view, clean\n"
    );
    assert!(!stderr(&output).contains("SUN_LEN"), "{}", stderr(&output));
    assert!(
        leftovers(&tmp).is_empty(),
        "the long TMPDIR must stay untouched: {:?}",
        leftovers(&tmp)
    );
    let uid = rustix::process::geteuid().as_raw();
    assert!(
        socket_dirs(pid, uid).is_empty(),
        "the socket directory outlived the run: {:?}",
        socket_dirs(pid, uid)
    );
}

/// What `check` left in `dir`.
fn leftovers(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// The entries of `/tmp` that run `check` as `pid` (owned by `uid`) made.
fn socket_dirs(pid: u32, uid: u32) -> Vec<String> {
    let prefix = format!("blastit-pg-{uid}-{pid}-");
    leftovers(Path::new("/tmp"))
        .into_iter()
        .filter(|name| name.starts_with(&prefix))
        .collect()
}
