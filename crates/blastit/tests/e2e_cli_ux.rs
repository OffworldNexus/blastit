//! The command line's refusals, against the real binary (`cli-ux.md` §1.2, R2, R21).
//!
//! A usage mistake on a public command exits `2`, writes nothing to stdout, and
//! prints one refusal on stderr: what happened, then a `fix:` line the developer
//! can paste. The texts below are the acceptance wording of §1.2, byte for byte.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::process::{Command, Output, Stdio};

use blastit_testkit::scratch::Scratch;

/// The binary cargo built for this suite.
const BINARY: &str = env!("CARGO_BIN_EXE_blastit");

/// Runs the binary with an explicit, empty environment and no colour.
fn run(tag: &str, arguments: &[&OsStr]) -> Output {
    let scratch = Scratch::private(&std::env::temp_dir(), "e2e", tag);
    let output = Command::new(BINARY)
        .args(arguments)
        .current_dir(scratch.path())
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/local/bin")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .output()
        .expect("run the blastit binary");
    drop(scratch);
    output
}

/// [`run`] with `&str` arguments.
fn run_str(tag: &str, arguments: &[&str]) -> Output {
    let arguments: Vec<&OsStr> = arguments
        .iter()
        .map(|argument| OsStr::new(*argument))
        .collect();
    run(tag, &arguments)
}

/// One case of the table: the arguments, the exit status, the start of the stdout
/// (empty for a refusal, which writes nothing there) and the exact stderr.
struct Case {
    argv: &'static [&'static str],
    code: i32,
    stdout: &'static str,
    stderr: &'static str,
}

/// Every rule that answers a command line, with its exit status and its exact
/// words. The refusals name the token that was wrong, and their `fix:` line is a
/// command that can be run (`cli-ux.md` §1.2, §5.5).
#[test]
fn every_rule_answers_with_its_exact_words_and_exit_status() {
    let cases = [
        // The harness's own flags never reach the tests.
        Case {
            argv: &["check", "--", "--blastit-live-server"],
            code: 2,
            stdout: "",
            stderr: "error: pytest arguments must not include `--blastit-live-server`: `blastit\n       check` provides the server\n  fix: blastit check --help\n",
        },
        // The internal grammar: exit 1, and no suggestion.
        Case {
            argv: &["--stage=1", "--seccomp=1"],
            code: 1,
            stdout: "",
            stderr: "error: `--seccomp` is only for `--role=dbproxy`\n",
        },
        Case {
            argv: &["--stage=1", "--dev-root=/x", "--dev-manifest-fd=3"],
            code: 1,
            stdout: "",
            stderr: "error: `--dev-manifest-fd` and `--dev-adopt-fd` come together\n",
        },
        Case {
            argv: &["--stage=1", "--dev-root=/x", "--dev-adopt-fd=3"],
            code: 1,
            stdout: "",
            stderr: "error: `--dev-manifest-fd` and `--dev-adopt-fd` come together\n",
        },
        Case {
            argv: &["--role=dbproxy", "--py-lib-fd=3"],
            code: 1,
            stdout: "",
            stderr: "error: `--py-lib-fd`/`--py-shim-fd` are only for `--stage=1` and\n       `--role=load-probe`\n",
        },
        Case {
            argv: &["--stage=1", "--py-shim-fd=3"],
            code: 1,
            stdout: "",
            stderr: "error: `--py-lib-fd` and `--py-shim-fd` must be given together\n",
        },
        // The internal refusals of `--stage` and `--role`: one `error:` shape, exit 1.
        Case {
            argv: &["--stage=1"],
            code: 1,
            stdout: "",
            stderr: "error: this stage is started by blastit, and was started without its\n       configuration\n",
        },
        Case {
            argv: &["--role=dbproxy"],
            code: 1,
            stdout: "",
            stderr: "error: the database proxy is started by blastit, and was started without its\n       pipes\n",
        },
        Case {
            argv: &["--role=nope"],
            code: 1,
            stdout: "",
            stderr: "error: there is no role `nope`\n",
        },
        // A word after `--` where the command takes none.
        Case {
            argv: &["--"],
            code: 2,
            stdout: "",
            stderr: "error: blastit takes no argument after `--`\n  fix: blastit --help\n",
        },
        Case {
            argv: &["dev", "--"],
            code: 2,
            stdout: "",
            stderr: "error: blastit dev takes no argument after `--`\n  fix: blastit dev --help\n",
        },
        Case {
            argv: &["fmt", "--"],
            code: 2,
            stdout: "",
            stderr: "error: blastit fmt takes no argument after `--`\n  fix: blastit fmt --help\n",
        },
        Case {
            argv: &["lsp", "--"],
            code: 2,
            stdout: "",
            stderr: "error: blastit lsp takes no argument after `--`\n  fix: blastit lsp --help\n",
        },
        // `help` names a command, and nothing else.
        Case {
            argv: &["help", "dev"],
            code: 0,
            stdout: "blastit dev: run the app on this machine, no sudo, with live reload\n",
            stderr: "",
        },
        Case {
            argv: &["help", "nope"],
            code: 2,
            stdout: "",
            stderr: "error: blastit has no command `nope`\n  fix: blastit --help\n",
        },
        Case {
            argv: &["help", "dev", "extra"],
            code: 2,
            stdout: "",
            stderr: "error: blastit help takes nothing after `extra`\n  fix: blastit --help\n",
        },
        // `--learn` decides whether `--dry-run` means anything.
        Case {
            argv: &["check", "--dry-run"],
            code: 2,
            stdout: "",
            stderr: "error: `--dry-run` is only valid with `--learn`\n  fix: blastit check --learn --dry-run\n",
        },
        // A dev-only flag on another command names the dev command.
        Case {
            argv: &["check", "--port", "8080"],
            code: 2,
            stdout: "",
            stderr: "error: `--port` is a `blastit dev` flag, not a `blastit check` flag\n  fix: blastit dev --port 8080\n",
        },
        Case {
            argv: &["check", "-p", "8080"],
            code: 2,
            stdout: "",
            stderr: "error: `--port` is a `blastit dev` flag, not a `blastit check` flag\n  fix: blastit dev --port 8080\n",
        },
        Case {
            argv: &["check", "--port=3000"],
            code: 2,
            stdout: "",
            stderr: "error: `--port` is a `blastit dev` flag, not a `blastit check` flag\n  fix: blastit dev --port=3000\n",
        },
        // Production's `--port` becomes `PORT`, and keeps the rest of the line.
        Case {
            argv: &["--port"],
            code: 2,
            stdout: "",
            stderr: "error: production blastit has no flag `--port`; it reads the PORT setting\n  fix: PORT=8080 blastit\n",
        },
        Case {
            argv: &["-p"],
            code: 2,
            stdout: "",
            stderr: "error: production blastit has no flag `-p`; it reads the PORT setting\n  fix: PORT=8080 blastit\n",
        },
        Case {
            argv: &["--port=3000"],
            code: 2,
            stdout: "",
            stderr: "error: production blastit has no flag `--port`; it reads the PORT setting\n  fix: PORT=3000 blastit\n",
        },
        Case {
            argv: &["--preset", "digitalocean-paas", "--port", "8080"],
            code: 2,
            stdout: "",
            stderr: "error: production blastit has no flag `--port`; it reads the PORT setting\n  fix: PORT=8080 blastit --preset digitalocean-paas\n",
        },
        // A suggestion never takes a value the line does not give, and never
        // repeats a flag the line has.
        Case {
            argv: &["--prot"],
            code: 2,
            stdout: "",
            stderr: "error: blastit has no flag `--prot`\n  fix: blastit --help\n",
        },
        Case {
            argv: &["dev", "--prot"],
            code: 2,
            stdout: "",
            stderr: "error: blastit dev has no flag `--prot`\n  fix: blastit dev --help\n",
        },
        Case {
            argv: &["dev", "--port", "3", "--prot", "4"],
            code: 2,
            stdout: "",
            stderr: "error: blastit dev has no flag `--prot`\n  fix: blastit dev --help\n",
        },
        // A flag given twice is named, with the help of its command.
        Case {
            argv: &["check", "--json", "--json"],
            code: 2,
            stdout: "",
            stderr: "error: `--json` is given twice\n  fix: blastit check --help\n",
        },
        Case {
            argv: &["dev", "--port", "3", "--port", "4"],
            code: 2,
            stdout: "",
            stderr: "error: `--port` is given twice\n  fix: blastit dev --help\n",
        },
        Case {
            argv: &[
                "--preset",
                "digitalocean-paas",
                "--preset",
                "compose-traefik",
            ],
            code: 2,
            stdout: "",
            stderr: "error: `--preset` is given twice\n  fix: blastit --help\n",
        },
        Case {
            argv: &["-V", "--version"],
            code: 2,
            stdout: "",
            stderr: "error: `--version` is given twice\n  fix: blastit --help\n",
        },
    ];
    for (index, case) in cases.iter().enumerate() {
        let arguments: Vec<&OsStr> = case.argv.iter().map(|word| OsStr::new(*word)).collect();
        let output = run(&format!("rule-{index}"), &arguments);
        let label = format!("{:?}", case.argv);
        assert_eq!(output.status.code(), Some(case.code), "{label}: {output:?}");
        if case.stdout.is_empty() {
            assert!(output.stdout.is_empty(), "{label} wrote stdout: {output:?}");
        } else {
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(stdout.starts_with(case.stdout), "{label}: {stdout}");
        }
        assert_eq!(
            String::from_utf8_lossy(&output.stderr),
            case.stderr,
            "{label}: the refusal text"
        );
    }
}

/// The stderr of a refusal, checked as the exact text it must be.
fn assert_refusal(output: &Output, code: i32, expected: &str, label: &str) {
    assert_eq!(output.status.code(), Some(code), "{label}: {output:?}");
    assert!(
        output.stdout.is_empty(),
        "{label} wrote stdout: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        expected,
        "{label}: the refusal text"
    );
}

/// §1.2: a mistyped command names the nearest command, and the fix is the command.
#[test]
fn a_mistyped_command_is_refused_with_the_nearest_command() {
    let output = run_str("typo-command", &["chek"]);
    assert_refusal(
        &output,
        2,
        "error: blastit has no command `chek`\n  fix: blastit check\n",
        "chek",
    );
}

/// §1.2: a mistyped flag of `dev` is exit `2` (it was `1`), and the fix is the
/// typed command with the one token replaced.
#[test]
fn a_mistyped_dev_flag_exits_two_with_the_typed_command_fixed() {
    let output = run_str("typo-flag", &["dev", "--prot", "3"]);
    assert_refusal(
        &output,
        2,
        "error: blastit dev has no flag `--prot`\n  fix: blastit dev --port 3\n",
        "dev --prot 3",
    );
}

/// §1.2: production has no `--port`; the setting is `PORT`, and the fix says so.
#[test]
fn a_dev_flag_on_production_names_the_port_setting() {
    let output = run_str("port-on-production", &["--port", "8080"]);
    assert_refusal(
        &output,
        2,
        "error: production blastit has no flag `--port`; it reads the PORT setting\n  fix: PORT=8080 blastit\n",
        "--port 8080",
    );
}

/// §1.2: an unknown preset names the presets, and the fix is the help.
#[test]
fn an_unknown_preset_names_the_presets_and_exits_two() {
    let output = run_str("unknown-preset", &["--preset", "nope"]);
    assert_refusal(
        &output,
        2,
        "error: there is no preset `nope`\n  why: the presets are digitalocean-paas and compose-traefik\n  fix: blastit --help\n",
        "--preset nope",
    );
}

/// A `--preset` value that is not UTF-8 gets the refusal every non-UTF-8 argument gets,
/// not a preset refusal: exit `2`, and nothing on stdout.
#[test]
fn a_non_utf8_preset_value_is_refused_as_any_non_utf8_argument() {
    let value = OsStr::from_bytes(b"digital\xffocean");
    let output = run("non-utf8-preset", &[OsStr::new("--preset"), value]);
    assert_refusal(
        &output,
        2,
        "error: an argument is not valid UTF-8\n  fix: blastit --help\n",
        "--preset with a non-UTF-8 value",
    );
}

/// No close match: the fix is the help of the command the typo was in.
#[test]
fn a_flag_with_no_close_match_points_at_the_command_help() {
    let output = run_str("no-match-flag", &["dev", "--zzzzzz"]);
    assert_refusal(
        &output,
        2,
        "error: blastit dev has no flag `--zzzzzz`\n  fix: blastit dev --help\n",
        "dev --zzzzzz",
    );
}

/// No close match at the top level: the fix is the top-level help.
#[test]
fn a_command_with_no_close_match_points_at_the_top_level_help() {
    let output = run_str("no-match-command", &["zzzzzz"]);
    assert_refusal(
        &output,
        2,
        "error: blastit has no command `zzzzzz`\n  fix: blastit --help\n",
        "zzzzzz",
    );
}

/// R21: a non-UTF-8 argument is a refusal, never a panic.
#[test]
fn a_non_utf8_argument_is_a_refusal_not_a_panic() {
    let bad = OsStr::from_bytes(b"\xff\xfe");
    for arguments in [vec![bad], vec![OsStr::new("check"), bad]] {
        let output = run("non-utf8", &arguments);
        assert_eq!(output.status.code(), Some(2), "{arguments:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{arguments:?}: {output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.starts_with("error: "), "{arguments:?}: {stderr}");
        assert!(!stderr.contains("panicked"), "{arguments:?}: {stderr}");
    }
}

/// The internal grammar is never offered as a fix: a public-looking attempt at
/// `--stage`, `--role` or a descriptor gets a refusal whose `fix:` line names no
/// internal flag.
#[test]
fn an_internal_flag_is_never_suggested_or_completed() {
    for (tag, arguments) in [
        ("internal-stage", &["--stage=1"][..]),
        ("internal-role", &["--role=dbproxy"][..]),
        ("internal-config-fd", &["--config-fd=3"][..]),
        ("internal-dev-root", &["dev", "--dev-root=/x"][..]),
        ("internal-dev-stage", &["dev", "--stage=1"][..]),
    ] {
        let output = run_str(tag, arguments);
        assert!(
            matches!(output.status.code(), Some(1 | 2)),
            "{arguments:?}: {output:?}"
        );
        assert!(output.stdout.is_empty(), "{arguments:?}: {output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        for line in stderr
            .lines()
            .filter(|line| line.trim_start().starts_with("fix:"))
        {
            for internal in ["--stage", "--role", "--config-fd", "--secrets-fd", "--dev-"] {
                assert!(
                    !line.contains(internal),
                    "{arguments:?} suggests {internal}: {stderr}"
                );
            }
        }
    }
}
