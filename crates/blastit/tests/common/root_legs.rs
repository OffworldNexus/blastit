//! The helpers the uid-0 legs share, whichever suite they are in
//! (`e2e_prod_refusals.rs` and `e2e_prod_provenance.rs`, `#[path]`-included so each
//! has one copy): the command that runs them, the root guard, the environment a
//! boot inherits, the refusal reader, the `ready` check and the fixture a leg
//! boots from.
//!
//! This module is ungated (no `python`/`php` feature), so a suite built without
//! them still compiles it; the include allows the items that suite does not use.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use blastit_testkit::scratch::Scratch;

/// How long a boot may take to bind, refuse, or answer.
pub const BOOT: Duration = Duration::from_secs(20);

/// The command that runs every uid-0 leg (the `#[ignore]`d ones) as root. It names
/// the target a leg's failure points at, so every suite that has such a leg names it.
pub const ROOT_RUNNER: &str = "make e2e-root";

/// The loader and interpreter variables the embedded CPython needs, exactly as
/// `make check` sets them; the children get `env_clear` so no ambient `BLASTIT_*`
/// can reach a case that is about the environment.
pub const RUNTIME_ENV: &[&str] = &["LD_LIBRARY_PATH", "PYTHONHOME"];

/// A uid-0 leg's first line: it fails, instead of passing without proving anything,
/// when it is run as another user. `leg` names the test.
pub fn require_root(leg: &str) {
    let uid = rustix::process::getuid().as_raw();
    assert!(
        uid == 0,
        "{leg} proves a promise only uid 0 can reach, and this process is uid {uid}: \
         run it with `{ROOT_RUNNER}` (it runs the `#[ignore]`d uid-0 legs under sudo)"
    );
}

/// A `0755` fixture directory holding `manifest` as its `Blastfile`, under `base`
/// (a deployment leg needs one no other uid can write). Removed when the case
/// passes, kept with its files when it panics.
pub fn fixture_in(base: &Path, tag: &str, manifest: &str) -> Scratch {
    let scratch = Scratch::shared(base, "blastit-prod", tag);
    fs::set_permissions(scratch.path(), fs::Permissions::from_mode(0o755))
        .expect("a readable fixture");
    let blastfile = scratch.write("Blastfile", manifest);
    fs::set_permissions(blastfile, fs::Permissions::from_mode(0o644))
        .expect("a readable Blastfile");
    scratch
}

/// The refusal a process printed, whichever stream its stage uses, with the JSON
/// escaping of an `app.output` sentence undone (and a pretty boot's plain sentence
/// kept as it was written).
pub fn refusal_of(stdout: &str, stderr: &str) -> String {
    let mut parts = vec![stderr.to_owned()];
    for line in stdout.lines() {
        match serde_json::from_str::<serde_json::Value>(line) {
            Ok(event) if event["event"] == "app.output" => {
                if let Some(text) = event["line"].as_str() {
                    parts.push(text.to_owned());
                }
            }
            Ok(_) => {}
            Err(_) => parts.push(line.to_owned()),
        }
    }
    parts.join("\n")
}

/// Whether a process announced `ready` — the ordered signal, not a port probe.
pub fn announced_ready(stdout: &str) -> bool {
    stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .any(|event| event["event"] == "ready")
        || stdout
            .lines()
            .any(|line| line.split_whitespace().any(|word| word == "ready"))
}
