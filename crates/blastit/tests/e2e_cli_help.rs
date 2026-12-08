#![allow(clippy::unwrap_used, clippy::expect_used)]
//! The help pages, against the real binary (`cli-ux.md` §1.2, §5.2, R1, R4).
//!
//! Each page is compared byte for byte with its golden file under `tests/help/`, at
//! `COLUMNS=80` off a terminal. No page is wider than 80 columns, the top-level page
//! names no runtime's tool, no page names an internal flag, and colour reaches a
//! terminal that can show it and nothing else.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use blastit_testkit::scratch::Scratch;

/// The binary cargo built for this suite.
const BINARY: &str = env!("CARGO_BIN_EXE_blastit");

/// Each page, the arguments that print it, and the golden file it is compared with.
const PAGES: &[(&str, &[&str])] = &[
    ("top", &["--help"]),
    ("dev", &["dev", "--help"]),
    ("check", &["check", "--help"]),
    ("fmt", &["fmt", "--help"]),
    ("lsp", &["lsp", "--help"]),
    ("completions", &["completions", "--help"]),
    ("help", &["help", "help"]),
];

/// The golden file of `name`, under this crate's `tests/help/`.
fn golden(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/help")
        .join(format!("{name}.txt"))
}

/// The binary with exactly `arguments` and `environment`, its output captured.
fn run(dir: &Path, arguments: &[&str], environment: &[(&str, &str)]) -> Output {
    Command::new(BINARY)
        .args(arguments)
        .current_dir(dir)
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/local/bin")
        .envs(environment.iter().copied())
        .stdin(Stdio::null())
        .output()
        .expect("run the blastit binary")
}

/// Each page is its golden file, byte for byte, when it goes to a pipe at 80 columns.
#[test]
fn every_page_is_its_golden_file() {
    let scratch = Scratch::private(&std::env::temp_dir(), "e2e", "help-golden");
    for &(name, arguments) in PAGES {
        let output = run(scratch.path(), arguments, &[("COLUMNS", "80")]);
        assert_eq!(output.status.code(), Some(0), "{name}: {output:?}");
        assert!(
            output.stderr.is_empty(),
            "{name} wrote stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let expected = fs::read_to_string(golden(name)).expect("the golden page is readable");
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            expected,
            "{name} differs from its golden page"
        );
    }
}

/// No line of any page is wider than 80 columns (R1).
#[test]
fn every_line_of_every_page_fits_80_columns() {
    let scratch = Scratch::private(&std::env::temp_dir(), "e2e", "help-width");
    for &(name, arguments) in PAGES {
        let output = run(scratch.path(), arguments, &[("COLUMNS", "80")]);
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            assert!(
                line.chars().count() <= 80,
                "{name}: `{line}` is wider than 80 columns"
            );
        }
    }
}

/// The top-level page is runtime-neutral: a runtime's tool is named only inside the
/// option it concerns, and the top-level page has no such option.
#[test]
fn the_top_level_page_names_no_runtime_tool() {
    let scratch = Scratch::private(&std::env::temp_dir(), "e2e", "help-neutral");
    let output = run(scratch.path(), &["--help"], &[]);
    let text = String::from_utf8_lossy(&output.stdout).to_lowercase();
    for word in ["pytest", "python", "node", "php", "vite", "npm"] {
        assert!(!text.contains(word), "`{word}` is on the top page: {text}");
    }
}

/// No page names an internal flag: the grammar stage 0 writes for its own images is
/// plumbing, and a page that lists it sells a flag nobody should type (`A-8`).
#[test]
fn no_page_names_an_internal_flag() {
    let scratch = Scratch::private(&std::env::temp_dir(), "e2e", "help-internal");
    for &(name, arguments) in PAGES {
        let text =
            String::from_utf8_lossy(&run(scratch.path(), arguments, &[]).stdout).into_owned();
        for flag in [
            "--stage",
            "--role",
            "--config-fd",
            "--dev-root",
            "--secrets-fd",
            "--dev-",
        ] {
            assert!(!text.contains(flag), "{name} names {flag}: {text}");
        }
    }
}

/// `test --help`, `check --help`, `help check`, `help test` and `check -h` print the same
/// page, and `-h`, `--help` and `help` print the top-level page.
#[test]
fn every_spelling_of_a_page_prints_the_same_bytes() {
    let scratch = Scratch::private(&std::env::temp_dir(), "e2e", "help-spelling");
    let check = run(scratch.path(), &["check", "--help"], &[]).stdout;
    for arguments in [
        &["test", "--help"][..],
        &["check", "-h"][..],
        &["help", "check"][..],
        &["help", "test"][..],
    ] {
        let output = run(scratch.path(), arguments, &[]);
        assert_eq!(output.status.code(), Some(0), "{arguments:?}: {output:?}");
        assert_eq!(output.stdout, check, "{arguments:?}");
    }
    let top = run(scratch.path(), &["--help"], &[]).stdout;
    for arguments in [&["-h"][..], &["help"][..]] {
        let output = run(scratch.path(), arguments, &[]);
        assert_eq!(output.status.code(), Some(0), "{arguments:?}: {output:?}");
        assert_eq!(output.stdout, top, "{arguments:?}");
    }
}

/// `NO_COLOR`, `TERM=dumb` and a pipe give no escape byte. `TERM=dumb` and a non-UTF-8
/// locale use the ASCII separator; a UTF-8 locale uses the middle dot.
#[test]
fn no_colour_and_no_terminal_mean_no_escape_bytes_and_ascii_separators() {
    let scratch = Scratch::private(&std::env::temp_dir(), "e2e", "help-plain");
    let environments: [&[(&str, &str)]; 3] = [
        &[("COLUMNS", "80")],
        &[("TERM", "xterm-256color"), ("NO_COLOR", "1")],
        &[("TERM", "dumb")],
    ];
    for environment in environments {
        let output = run(scratch.path(), &["dev", "--help"], environment);
        assert_eq!(output.status.code(), Some(0), "{environment:?}: {output:?}");
        assert!(
            !output.stdout.contains(&0x1b),
            "{environment:?} wrote an escape byte"
        );
    }
    let ascii = run(scratch.path(), &["dev", "--help"], &[("TERM", "dumb")]);
    assert!(
        String::from_utf8_lossy(&ascii.stdout)
            .contains("Exit codes: 0 stopped - 1 could not start - 2 usage or configuration error"),
        "{ascii:?}"
    );
    let unicode = run(scratch.path(), &["dev", "--help"], &[("LANG", "C.UTF-8")]);
    assert!(
        String::from_utf8_lossy(&unicode.stdout)
            .contains("Exit codes: 0 stopped · 1 could not start · 2 usage or configuration error"),
        "{unicode:?}"
    );
    assert!(!unicode.stdout.contains(&0x1b), "{unicode:?}");
}

/// The path of `script(1)`, found through this process's own `PATH`.
fn script_on_path() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|directory| directory.join("script"))
        .find(|candidate| candidate.is_file())
}

/// `'<binary>' '<arg>' …`, for `script -c`'s shell line.
fn shell_command(arguments: &[&str]) -> String {
    let mut line = format!("'{BINARY}'");
    for argument in arguments {
        line.push_str(&format!(" '{argument}'"));
    }
    line
}

/// The real binary under the pty `script(1)` allocates: the only way it can see a
/// terminal, because `Command::output()` always hands it pipes.
fn run_in_pty(script: &Path, dir: &Path, command: &str, environment: &[(&str, &str)]) -> Output {
    Command::new(script)
        .args(["-q", "-e", "-c", command, "/dev/null"])
        .current_dir(dir)
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/local/bin")
        .envs(environment.iter().copied())
        .stdin(Stdio::null())
        .output()
        .expect("run the binary under a pty")
}

/// Colour reaches a colour-capable terminal and nothing else: the pty shows the page in
/// colour, and `NO_COLOR` or `TERM=dumb` on the same pty does not.
#[test]
fn colour_is_only_on_a_colour_capable_terminal() {
    let script = script_on_path().unwrap_or_else(|| {
        panic!(
            "the colour rule runs the real binary under `script(1)`'s pty, and no `script` is on \
             PATH: install util-linux (Debian/Ubuntu: `apt install util-linux`; \
             Alpine: `apk add util-linux-misc`)"
        )
    });
    let scratch = Scratch::private(&std::env::temp_dir(), "e2e", "help-pty");
    let help = shell_command(&["--help"]);

    let coloured = run_in_pty(
        &script,
        scratch.path(),
        &help,
        &[("TERM", "xterm-256color")],
    );
    assert_eq!(coloured.status.code(), Some(0), "{coloured:?}");
    assert!(
        coloured.stdout.contains(&0x1b),
        "a colour-capable terminal gets the coloured page: {}",
        String::from_utf8_lossy(&coloured.stdout)
    );

    for environment in [
        &[("TERM", "xterm-256color"), ("NO_COLOR", "1")][..],
        &[("TERM", "dumb")][..],
    ] {
        let output = run_in_pty(&script, scratch.path(), &help, environment);
        assert!(
            !output.stdout.contains(&0x1b),
            "{environment:?} on a pty wrote an escape byte: {}",
            String::from_utf8_lossy(&output.stdout)
        );
    }
}

/// `help` with a word that names no command: a refusal that points at the nearest
/// command's help, or at the top-level help when no command is similar enough.
#[test]
fn a_help_word_that_names_no_command_points_at_the_nearest_one() {
    let scratch = Scratch::private(&std::env::temp_dir(), "e2e", "help-refusal");
    let typo = run(scratch.path(), &["help", "chek"], &[]);
    assert_eq!(typo.status.code(), Some(2), "{typo:?}");
    assert!(typo.stdout.is_empty(), "{typo:?}");
    assert_eq!(
        String::from_utf8_lossy(&typo.stderr),
        "error: blastit has no command `chek`\n  fix: blastit help check\n"
    );
    let unknown = run(scratch.path(), &["help", "nope"], &[]);
    assert_eq!(unknown.status.code(), Some(2), "{unknown:?}");
    assert_eq!(
        String::from_utf8_lossy(&unknown.stderr),
        "error: blastit has no command `nope`\n  fix: blastit --help\n"
    );
}
