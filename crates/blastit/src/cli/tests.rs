//! The command line's own tests (`cli-ux.md` §7): clap's command model is well
//! formed, the public flags still route as public, and no argv, hostile or random,
//! panics the route or leaves its refusal outside exit `1` or `2`.
//!
//! These call the pure [`route`]; it starts no server and writes nothing.

use std::ffi::{CString, OsString};
use std::os::unix::ffi::OsStringExt;

use clap::CommandFactory;

use super::args::Cli;
use super::environment::Snapshot;
use super::exec;
use super::handoff::DONE;
use super::reexec::Reexec;
use super::route::{Route, route};

/// The public command model is well formed: clap's own debug checks pass.
#[test]
fn the_public_command_model_is_well_formed() {
    Cli::command().debug_assert();
}

/// The internal command model is well formed, too.
#[test]
fn the_internal_command_model_is_well_formed() {
    Reexec::command().debug_assert();
}

/// The public flags keep their grammar: each line is a public command, not a refusal.
#[test]
fn the_public_flags_still_route_as_public() {
    let lines: [&[&str]; 7] = [
        &["dev", "--port", "3"],
        &[
            "dev",
            "--port=3",
            "--host",
            "127.0.0.1",
            "--learn",
            "--no-reload",
        ],
        &["check", "--json", "--learn", "--dry-run"],
        &["test", "--", "-k", "smoke"],
        &["fmt", "--check", "Blastfile"],
        &["lsp"],
        &["--preset", "digitalocean-paas"],
    ];
    for line in lines {
        let argv = words(line);
        assert!(
            matches!(route(&argv), Route::Public(_)),
            "`{line:?}` is a public command line"
        );
    }
}

/// A line whose key is `--stage` or `--role` belongs to the internal grammar.
#[test]
fn an_internal_key_selects_the_internal_grammar() {
    let lines: [&[&str]; 3] = [&["--stage=1"], &["--role=dbproxy"], &["--stage", "1"]];
    for line in lines {
        let argv = words(line);
        assert!(
            matches!(
                route(&argv),
                Route::Internal(_) | Route::Refuse { exit: 1, .. }
            ),
            "`{line:?}` is an internal command line"
        );
    }
}

/// The known hostile shapes: invalid UTF-8, empty and bare separators, a 100 KiB
/// argument, and every internal flag fed to the public grammar.
#[test]
fn hostile_argv_is_answered_and_never_panics() {
    let bad = OsString::from_vec(vec![0xff, 0xfe, b'-', b'-']);
    let long = OsString::from("x".repeat(100 * 1024));
    let cases: Vec<Vec<OsString>> = vec![
        vec![bad.clone()],
        vec![OsString::from("check"), bad.clone()],
        vec![OsString::from("dev"), OsString::from("--port"), bad.clone()],
        words(&["--="]),
        words(&["-"]),
        words(&[""]),
        words(&["--"]),
        words(&["--=x"]),
        words(&["--stage="]),
        words(&["--role="]),
        words(&["dev", "--port="]),
        words(&["--preset", ""]),
        words(&["--preset="]),
        words(&["-V", "-h"]),
        words(&["--stage=1", "--role=dbproxy", "--config-fd=3"]),
        words(&["check", "--", "--blastit-manifest"]),
        vec![long.clone()],
        vec![OsString::from("dev"), long.clone()],
        vec![OsString::from("--preset"), long],
    ];
    for case in &cases {
        assert_sound(case);
    }
}

/// Ten thousand seeded random command lines (`xorshift`, no dependency): the same
/// lines on every run, each answered without a panic and with exit `1` or `2` when
/// refused.
#[test]
fn ten_thousand_seeded_random_command_lines_are_answered() {
    let mut rng = Xorshift(0x9E37_79B9_7F4A_7C15);
    for _ in 0..10_000 {
        let length = rng.below(6);
        let argv: Vec<OsString> = (0..length)
            .map(|_| {
                if rng.below(40) == 0 {
                    OsString::from_vec(vec![0xff, b'a'])
                } else {
                    OsString::from(TOKENS[rng.below(TOKENS.len())])
                }
            })
            .collect();
        assert_sound(&argv);
    }
}

/// Every word a random line is built from: each public and internal flag, the
/// values that break them, and the separators.
const TOKENS: &[&str] = &[
    "dev",
    "check",
    "test",
    "fmt",
    "lsp",
    "help",
    "-h",
    "--help",
    "-V",
    "--version",
    "--json",
    "--learn",
    "--dry-run",
    "--check",
    "--no-reload",
    "--",
    "--preset",
    "--preset=nope",
    "nope",
    "digitalocean-paas",
    "--port",
    "--port=0",
    "70000",
    "8080",
    "-p",
    "--host",
    "999.9.9.9",
    "--prot",
    "--manifest",
    "--stage",
    "--stage=1",
    "--role=dbproxy",
    "--config-fd=3",
    "--secrets-fd=-1",
    "--dev-root=/x",
    "--dev-reload=on",
    "--seccomp=1",
    "--dbproxy-pid=x",
    "--blastit-manifest",
    "=",
    "-",
    "--=",
    "",
    "x",
];

/// A xorshift generator: small, seeded and dependency-free.
struct Xorshift(u64);

impl Xorshift {
    /// The next pseudo-random number.
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    /// A number in `0..bound`, for `bound > 0`.
    fn below(&mut self, bound: usize) -> usize {
        usize::try_from(self.next() % u64::try_from(bound).unwrap_or(1)).unwrap_or(0)
    }
}

/// The route of `argv` panics nowhere, and a refusal exits `1` or `2`.
fn assert_sound(argv: &[OsString]) {
    match route(argv) {
        Route::Refuse { exit, .. } => {
            assert!(matches!(exit, 1 | 2), "{argv:?}: refused with exit {exit}");
        }
        Route::Print(_) | Route::Help(_) | Route::Public(_) | Route::Internal(_) => {}
    }
}

/// The new image's environment is the snapshot byte for byte, a stale
/// `BLASTIT_HANDOFF_DONE` dropped, and exactly one `BLASTIT_HANDOFF_DONE=1` at the end.
/// The snapshot is passed in, so no process environment is read or changed here.
#[test]
fn the_handed_environment_is_the_snapshot_with_one_done_marker() {
    let snapshot = Snapshot::new(vec![
        (OsString::from("PATH"), OsString::from("/usr/bin")),
        (OsString::from("RAW"), OsString::from_vec(vec![0xff, b'a'])),
        (OsString::from(DONE), OsString::from("0")),
    ]);
    let entries = exec::environment(&snapshot);
    let bytes: Vec<&[u8]> = entries.iter().map(CString::as_bytes).collect();
    let marker = format!("{DONE}=");
    let done_once = format!("{DONE}=1");
    assert!(bytes.contains(&&b"PATH=/usr/bin"[..]), "{bytes:?}");
    assert!(bytes.contains(&&b"RAW=\xffa"[..]), "{bytes:?}");
    let markers = bytes
        .iter()
        .filter(|entry| entry.starts_with(marker.as_bytes()))
        .count();
    assert_eq!(markers, 1, "{bytes:?}");
    assert_eq!(bytes.last(), Some(&done_once.as_bytes()), "{bytes:?}");
    assert_eq!(bytes.len(), 3, "{bytes:?}");
}

/// The arguments of a line, as the operating system hands them over.
fn words(line: &[&str]) -> Vec<OsString> {
    line.iter().map(OsString::from).collect()
}
