//! `-q`/`--quiet` and `-v`/`--verbose`, against the real binary (`cli-ux.md` §1.1, R12,
//! §4.5, §5.1).
//!
//! The two flags are global: they stand before or after the command, and they set the
//! minimum level of every event over `BLASTIT_LOG_LEVEL`, in either direction. `-q` also
//! hides the dev banner and the phase lines; the product of a command is never hidden,
//! so a `check` report keeps its stdout. The boots are static sites, which need neither
//! Python nor PostgreSQL. The one check case uses the suite shim the other check legs use.

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[allow(dead_code)]
#[path = "common/exec.rs"]
mod exec;

#[allow(dead_code)]
#[path = "common/ports.rs"]
mod ports;

#[allow(dead_code)]
#[path = "common/project.rs"]
mod project;

#[allow(dead_code)]
#[path = "common/views.rs"]
mod views;

#[allow(dead_code)]
#[path = "common/boot.rs"]
mod boot;

#[cfg(all(feature = "static", feature = "python"))]
#[allow(dead_code)]
#[path = "common/check_suite.rs"]
mod check_suite;

use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use blastit_testkit::scratch::Scratch;
use boot::BootCommand;
use project::Project;

/// The binary cargo built for this suite.
const BINARY: &str = env!("CARGO_BIN_EXE_blastit");

/// The one Blastfile every boot serves: a static mount of `public/`, with no app.
const SITE_MANIFEST: &str = "static \"/\" {\n    root \"public\"\n}\n";

/// How long a boot may take to answer `GET /` before the case gives up.
const ANSWER_WAIT: Duration = Duration::from_secs(30);

/// The step words of a dev boot's `boot` debug rows, in the order a boot passes them
/// (`stage0/steps.rs`). The last one is logged just before the exec of stage 1.
const STEPS: [&str; 4] = [
    "manifest-checked",
    "sockets-bound",
    "dbproxy-forked",
    "stage1-exec",
];

/// One boot at a time across this file: each case is a wall-clock leg, and a second boot
/// on a loaded host can take the time the first one needs to answer.
static SERIAL: Mutex<()> = Mutex::new(());

/// Runs the binary with a clean environment, in a scratch directory, with no colour.
fn run_cli(tag: &str, arguments: &[&str]) -> Output {
    let scratch = Scratch::private(&std::env::temp_dir(), "e2e", tag);
    let output = run_in(scratch.path(), arguments, &[]);
    drop(scratch);
    output
}

/// Runs the binary in `dir` with a clean environment, `environment` on top, and no colour.
fn run_in(dir: &Path, arguments: &[&str], environment: &[(&str, &str)]) -> Output {
    Command::new(BINARY)
        .args(arguments)
        .current_dir(dir)
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/local/bin")
        .env("NO_COLOR", "1")
        .envs(environment.iter().copied())
        .stdin(Stdio::null())
        .output()
        .expect("run the blastit binary")
}

/// The text of one stream, lossily decoded.
fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Whether a pretty row of `level` is in `output`: the level is the row's second word, so
/// a message that merely contains the word does not count.
fn has_level(output: &str, level: &str) -> bool {
    output
        .lines()
        .any(|line| line.split_whitespace().nth(1) == Some(level))
}

/// The step words of the `boot` debug rows in `stdout`, in the order they were printed.
fn boot_steps(stdout: &str) -> Vec<String> {
    stdout
        .lines()
        .filter(|line| {
            let mut words = line.split_whitespace();
            words.nth(1) == Some("DEBUG") && words.next() == Some("boot")
        })
        .filter_map(|line| {
            line.split_whitespace()
                .find(|word| STEPS.contains(word))
                .map(str::to_string)
        })
        .collect()
}

/// A project that serves one static mount and nothing else.
fn site(tag: &str) -> Project {
    let project = Project::new(tag);
    project.write("Blastfile", SITE_MANIFEST);
    project.write("public/index.html", "<h1>quiet</h1>\n");
    project
}

/// What a `blastit dev` boot printed, once it had answered and been stopped.
struct Served {
    stdout: String,
    stderr: String,
}

impl Served {
    /// Both streams as one text, for the checks that do not care which one a row is on.
    fn both(&self) -> String {
        format!("{}\n{}", self.stdout, self.stderr)
    }

    /// Whether the boot lost its port to another process, so the case may try another.
    fn lost_the_port(&self) -> bool {
        ports::lost_the_port(&self.stdout) || ports::lost_the_port(&self.stderr)
    }
}

/// Boots `blastit dev` on `site` with `arguments` after `dev`, and `environment`, waits
/// until `GET /` answers `200`, stops the boot, and returns what it printed.
fn served(site: &Path, arguments: &[&str], environment: &[(&str, &str)]) -> Served {
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    ports::boot_on_free_port(
        |port| serve_once(site, arguments, environment, port),
        Served::lost_the_port,
    )
}

/// One boot on `port`: see [`served`].
fn serve_once(site: &Path, arguments: &[&str], environment: &[(&str, &str)], port: u16) -> Served {
    let port_text = port.to_string();
    let mut boot = BootCommand::new(BINARY)
        .dir(site)
        .args(&["dev"])
        .args(arguments)
        .args(&["--port", port_text.as_str()])
        .inherit(&["PATH", "HOME", "TMPDIR", "LD_LIBRARY_PATH"])
        .env("BLASTIT_MEM_HIGH_WATERMARK", "100");
    for &(name, value) in environment {
        boot = boot.env(name, value);
    }
    let mut running = boot.spawn(port);
    let answered = running.wait_answer("/", ANSWER_WAIT, |reply| reply.status == 200);
    running.terminate();
    let served = Served {
        stdout: running.stdout_text(),
        stderr: running.stderr_text(),
    };
    if answered.is_err() && !served.lost_the_port() {
        panic!("the boot never answered `GET /`:\n{}", served.both());
    }
    served
}

/// `-q` and `-v` say opposite things: a line with both is refused on stderr, and the fix
/// is the same line with `-q` dropped, the `q` letters of a cluster included.
#[test]
fn quiet_and_verbose_together_are_refused_on_every_line() {
    let lines: [(&[&str], &str); 4] = [
        (&["-q", "-v", "dev"], "blastit -v dev"),
        (&["dev", "--quiet", "--verbose"], "blastit dev --verbose"),
        (&["check", "-v", "--quiet"], "blastit check -v"),
        (&["-qv", "dev"], "blastit -v dev"),
    ];
    for (index, (arguments, fix)) in lines.iter().enumerate() {
        let output = run_cli(&format!("both-{index}"), arguments);
        assert_eq!(output.status.code(), Some(2), "{arguments:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{arguments:?}: {output:?}");
        assert_eq!(
            text(&output.stderr),
            format!("error: `-q` and `-v` cannot be used together\n  fix: {fix}\n"),
            "{arguments:?}"
        );
    }
}

/// Each verbosity flag takes one spelling per line: a second `-v`, or `-vv`, is refused.
#[test]
fn a_repeated_verbosity_flag_is_refused() {
    let lines: [(&[&str], &str); 3] = [
        (&["-v", "dev", "-v"], "-v"),
        (&["-vv", "dev"], "-v"),
        (&["--quiet", "dev", "-q"], "-q"),
    ];
    for (index, (arguments, flag)) in lines.iter().enumerate() {
        let output = run_cli(&format!("twice-{index}"), arguments);
        assert_eq!(output.status.code(), Some(2), "{arguments:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{arguments:?}: {output:?}");
        assert!(
            text(&output.stderr).starts_with(&format!("error: `{flag}` is given twice\n")),
            "{arguments:?}: {}",
            text(&output.stderr)
        );
    }
}

/// A value that starts with a dash is a value, not a cluster: `-11` is not `-1` twice.
#[test]
fn a_flag_value_is_never_read_as_a_repeated_cluster() {
    let output = run_cli("value-not-cluster", &["dev", "--port", "-11"]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert!(
        !text(&output.stderr).contains("given twice"),
        "{}",
        text(&output.stderr)
    );
}

/// The flags are accepted before the command and after it. A refusal of the command's own
/// mistake shows that the flag was parsed: an unknown flag would say `has no flag`.
#[test]
fn the_flags_stand_before_or_after_the_command() {
    let refused: [(&[&str], &str); 4] = [
        (
            &["dev", "--port", "x", "-q"],
            "`--port` wants a whole number",
        ),
        (
            &["-q", "dev", "--port", "x"],
            "`--port` wants a whole number",
        ),
        (
            &["check", "--dry-run", "--verbose"],
            "`--dry-run` is only valid with `--learn`",
        ),
        (
            &["--verbose", "check", "--dry-run"],
            "`--dry-run` is only valid with `--learn`",
        ),
    ];
    for (index, (arguments, expected)) in refused.iter().enumerate() {
        let output = run_cli(&format!("place-{index}"), arguments);
        let stderr = text(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{arguments:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{arguments:?}: {output:?}");
        assert!(stderr.contains(expected), "{arguments:?}: {stderr}");
        assert!(!stderr.contains("has no flag"), "{arguments:?}: {stderr}");
    }

    let help = run_cli("place-help", &["help", "dev", "-v"]);
    assert_eq!(help.status.code(), Some(0), "{help:?}");
    assert!(
        text(&help.stdout).contains("usage: blastit dev"),
        "{help:?}"
    );
}

/// The production help lists the two flags, one line each, in the reference's words, and
/// says where the flags may stand and what they leave alone.
#[test]
fn the_help_names_both_flags_in_one_line_each() {
    let help = run_cli("help-flags", &["--help"]);
    assert_eq!(help.status.code(), Some(0), "{help:?}");
    let stdout = text(&help.stdout);
    assert!(
        stdout.contains("  -q, --quiet     only problems and results: no banner, no `info` rows, app output included; warnings and errors still print (default: `info`)\n"),
        "{stdout}"
    );
    assert!(
        stdout.contains("  -v, --verbose   add `debug` events (default level: `info`)\n"),
        "{stdout}"
    );
    assert!(
        stdout.contains("-q and -v may stand before or after the command. They have no effect on fmt, lsp, help or completions.\n"),
        "{stdout}"
    );
}

/// `-q` hides the banner and the `info` rows of a boot, and keeps a warning: the
/// `BLASTIT_SECCOMP=0` notice is a warning the boot prints on every run.
#[test]
fn quiet_hides_the_banner_and_the_info_rows_but_keeps_the_warning() {
    let project = site("quiet-dev");
    let quiet = served(&project.dir, &["-q"], &[("BLASTIT_SECCOMP", "0")]);
    let text = quiet.both();
    assert!(
        !text.contains("blastit dev ·"),
        "the banner is hidden: {text}"
    );
    assert!(!has_level(&text, "INFO"), "no info row: {text}");
    assert!(!has_level(&text, "DEBUG"), "no debug row: {text}");
    assert!(
        text.contains("BLASTIT_SECCOMP=0: syscall and egress filtering"),
        "the warning still shows: {text}"
    );
}

/// The default boot prints the banner and `info` rows and no `debug` row, and no boot
/// step; `-v` adds the `debug` rows the default does not print, one per step, in order.
#[test]
fn verbose_adds_the_debug_rows_the_default_does_not_print() {
    let project = site("verbose-dev");
    let default = served(&project.dir, &[], &[]);
    assert!(
        default.stdout.contains("blastit dev ·"),
        "{}",
        default.both()
    );
    assert!(has_level(&default.stdout, "INFO"), "{}", default.both());
    assert!(!has_level(&default.both(), "DEBUG"), "{}", default.both());
    assert!(boot_steps(&default.stdout).is_empty(), "{}", default.both());

    let verbose = served(&project.dir, &["-v"], &[]);
    assert!(
        verbose.stdout.contains("blastit dev ·"),
        "{}",
        verbose.both()
    );
    assert!(has_level(&verbose.stdout, "DEBUG"), "{}", verbose.both());
    assert_eq!(boot_steps(&verbose.stdout), STEPS, "{}", verbose.both());
}

/// The flag beats `BLASTIT_LOG_LEVEL` in both directions: `-v` shows debug rows over an
/// `error` level, and `-q` hides the info and debug rows over a `debug` level. The banner
/// is an `info` row too, so the level that hides the info rows hides it.
#[test]
fn the_flag_beats_the_variable_in_both_directions() {
    let project = site("beats-variable");
    let raised = served(&project.dir, &["-v"], &[("BLASTIT_LOG_LEVEL", "error")]);
    assert!(has_level(&raised.stdout, "DEBUG"), "{}", raised.both());
    assert_eq!(boot_steps(&raised.stdout), STEPS, "{}", raised.both());

    let lowered = served(&project.dir, &["-q"], &[("BLASTIT_LOG_LEVEL", "debug")]);
    assert!(!has_level(&lowered.both(), "INFO"), "{}", lowered.both());
    assert!(!has_level(&lowered.both(), "DEBUG"), "{}", lowered.both());
    assert!(
        !lowered.stdout.contains("blastit dev ·"),
        "{}",
        lowered.both()
    );

    let variable = served(&project.dir, &[], &[("BLASTIT_LOG_LEVEL", "error")]);
    assert!(!has_level(&variable.both(), "INFO"), "{}", variable.both());
    assert!(!has_level(&variable.both(), "DEBUG"), "{}", variable.both());
    assert!(
        !variable.stdout.contains("blastit dev ·"),
        "BLASTIT_LOG_LEVEL=error hides the banner: {}",
        variable.both()
    );
    assert!(
        boot_steps(&variable.stdout).is_empty(),
        "{}",
        variable.both()
    );
}

/// `dev --learn` under `-q` keeps the `[LEARN MODE]` badge: the banner is gone, so the
/// badge is a `warn` row, and a learning run is never silent about learning.
#[test]
fn quiet_learn_keeps_the_learn_badge() {
    let project = site("quiet-learn");
    let learn = served(&project.dir, &["-q", "--learn"], &[]);
    assert!(!learn.stdout.contains("blastit dev ·"), "{}", learn.both());
    assert!(
        has_level(&learn.stdout, "WARN") && learn.stdout.contains("[LEARN MODE]"),
        "the badge shows at warn: {}",
        learn.both()
    );
}

/// `-q` on `check` changes nothing a person reads from the report: the stdout is the same
/// bytes as without the flag, and the warning about the unrequested mount still shows.
#[cfg(all(feature = "static", feature = "python"))]
#[test]
fn quiet_check_prints_the_same_report_and_keeps_the_warning() {
    let project = Project::new("quiet-check");
    project.write(
        "Blastfile",
        "entrypoint python \"demo:application\"\n\nview api GET \"/api/*\" {}\n\n\
         static \"/site\" {\n    root \"public\"\n}\n",
    );
    project.write("public/index.html", "<h1>static</h1>\n");
    let manifest = std::fs::read_to_string(project.path("Blastfile")).expect("the manifest");
    let shim = check_suite::fixture(
        &project.dir,
        &manifest,
        &serde_json::json!({"http": [{"method": "GET", "path": "/api/notes"}]}),
    );
    let tmp = project.path("tmp");
    blastit_testkit::fs::create_dirs(&tmp).expect("the fixture TMPDIR");
    let shim = shim.to_str().expect("a UTF-8 shim path");
    let tmp = tmp.to_str().expect("a UTF-8 fixture path");
    let environment = [("BLASTIT_PYTHON", shim), ("TMPDIR", tmp)];

    let json = run_in(&project.dir, &["check", "--json"], &environment);
    assert_eq!(json.status.code(), Some(0), "{}", text(&json.stderr));
    let quiet_json = run_in(&project.dir, &["check", "-q", "--json"], &environment);
    assert_eq!(
        quiet_json.status.code(),
        Some(0),
        "{}",
        text(&quiet_json.stderr)
    );
    assert_eq!(quiet_json.stdout, json.stdout, "the document is unchanged");
    assert!(
        text(&quiet_json.stderr).contains("was never requested"),
        "the warning still shows: {}",
        text(&quiet_json.stderr)
    );

    let human = run_in(&project.dir, &["check"], &environment);
    let quiet_human = run_in(&project.dir, &["check", "-q"], &environment);
    assert_eq!(quiet_human.status.code(), Some(0), "{quiet_human:?}");
    assert_eq!(quiet_human.stdout, human.stdout, "the report is unchanged");
}
