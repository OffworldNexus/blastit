//! `--color` and the terminal width, against the real binary (`cli-ux.md` §3 R4 and
//! R19, §4.3).
//!
//! `--color` is read where the command line is read, so it decides every stream the
//! same way whether it comes before the command or after it. The probe is the refusal
//! `blastit dev --port x`: the same bytes on every run, written to stderr, so an
//! escape code on stderr is the colour decision itself. The terminal cases run the
//! binary on a real pseudo-terminal (`common/pty.rs`), which needs no external tool.

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "common/pty.rs"]
mod pty;

use std::process::{Command, Output, Stdio};

use blastit_testkit::scratch::Scratch;

/// The binary cargo built for this suite.
const BINARY: &str = env!("CARGO_BIN_EXE_blastit");

/// The colour of an `error:` head: bold red, then the word.
const RED_ERROR: &str = "\u{1b}[1;31merror:";

/// The probe: `--port` takes a number, so this is a refusal on every run.
const REFUSAL: [&str; 3] = ["dev", "--port", "x"];

/// One row of the R4 table: the flags before the command, the environment, and whether
/// the refusal is coloured.
type Rule<'a> = (&'a [&'a str], &'a [(&'a str, &'a str)], bool);

/// Runs the binary on pipes, with `environment` and nothing else but `PATH`.
fn run(tag: &str, arguments: &[&str], environment: &[(&str, &str)]) -> Output {
    let scratch = Scratch::private(&std::env::temp_dir(), "e2e", tag);
    let output = Command::new(BINARY)
        .args(arguments)
        .current_dir(scratch.path())
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/local/bin")
        .envs(environment.iter().copied())
        .stdin(Stdio::null())
        .output()
        .expect("run the blastit binary");
    drop(scratch);
    output
}

/// Runs the binary on a real terminal of `columns` columns (or of no known width).
fn on_terminal(
    tag: &str,
    arguments: &[&str],
    columns: Option<u16>,
    environment: &[(&str, &str)],
) -> Output {
    let scratch = Scratch::private(&std::env::temp_dir(), "e2e", tag);
    let output = pty::run(BINARY, scratch.path(), arguments, columns, environment);
    drop(scratch);
    output
}

/// Whether the refusal on stderr starts its `error:` head in colour.
fn coloured(output: &Output) -> bool {
    String::from_utf8_lossy(&output.stderr).contains(RED_ERROR)
}

/// Whether any escape code reached stderr.
fn any_escape(output: &Output) -> bool {
    output.stderr.contains(&0x1b)
}

/// The non-empty lines a terminal carried, without the carriage returns of its line ends.
fn terminal_lines(output: &Output) -> Vec<String> {
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| line.trim_end_matches('\r').to_string())
        .filter(|line| !line.is_empty())
        .collect()
}

/// Every R4 rule, in order, on a pipe. The refusal is coloured exactly when the first
/// rule that applies says so.
#[test]
fn the_colour_rules_decide_a_refusal_on_a_pipe_in_order() {
    let rows: [Rule<'_>; 13] = [
        // rule 1: `--color never` beats CLICOLOR_FORCE
        (&["--color", "never"], &[("CLICOLOR_FORCE", "1")], false),
        // rule 2: `--color always` beats NO_COLOR, even on a pipe
        (&["--color", "always"], &[("NO_COLOR", "1")], true),
        // rule 2 again: `--color always` beats TERM=dumb too
        (&["--color", "always"], &[("TERM", "dumb")], true),
        // rule 3: NO_COLOR beats CLICOLOR_FORCE
        (&[], &[("NO_COLOR", "1"), ("CLICOLOR_FORCE", "1")], false),
        // rule 4: TERM=dumb beats CLICOLOR_FORCE
        (&[], &[("TERM", "dumb"), ("CLICOLOR_FORCE", "1")], false),
        // rule 5: CLICOLOR_FORCE colours a pipe
        (&[], &[("CLICOLOR_FORCE", "1")], true),
        // CLICOLOR_FORCE=0 forces nothing
        (&[], &[("CLICOLOR_FORCE", "0")], false),
        // an empty CLICOLOR_FORCE forces nothing either
        (&[], &[("CLICOLOR_FORCE", "")], false),
        // rule 6: a pipe is plain
        (&[], &[], false),
        // an empty NO_COLOR is not a rule, so CLICOLOR_FORCE still colours
        (&[], &[("NO_COLOR", ""), ("CLICOLOR_FORCE", "1")], true),
        // an empty NO_COLOR alone is not a rule either: a pipe is plain
        (&[], &[("NO_COLOR", "")], false),
        // an explicit `auto` is the default: a pipe is plain
        (&["--color", "auto"], &[], false),
        // and `auto` still lets CLICOLOR_FORCE colour a pipe
        (&["--color", "auto"], &[("CLICOLOR_FORCE", "1")], true),
    ];
    for (index, (before, environment, expected)) in rows.iter().enumerate() {
        let mut arguments: Vec<&str> = before.to_vec();
        arguments.extend(REFUSAL);
        let output = run(&format!("rule-{index}"), &arguments, environment);
        let label = format!("{arguments:?} with {environment:?}");
        assert_eq!(output.status.code(), Some(2), "{label}: {output:?}");
        assert!(output.stdout.is_empty(), "{label} wrote stdout: {output:?}");
        assert_eq!(coloured(&output), *expected, "{label}: {output:?}");
        if !expected {
            assert!(!any_escape(&output), "{label} leaked an escape: {output:?}");
        }
    }
}

/// `--color` is accepted after the command as well, in both of its spellings.
#[test]
fn the_colour_flag_is_read_after_the_command_too() {
    let spaced = run(
        "after-spaced",
        &["dev", "--port", "x", "--color", "always"],
        &[],
    );
    assert_eq!(spaced.status.code(), Some(2), "{spaced:?}");
    assert!(coloured(&spaced), "{spaced:?}");

    let inline = run(
        "after-inline",
        &["dev", "--port", "x", "--color=always"],
        &[],
    );
    assert!(coloured(&inline), "{inline:?}");

    let never = run(
        "after-never",
        &["dev", "--color", "never", "--port", "x"],
        &[("CLICOLOR_FORCE", "1")],
    );
    assert_eq!(never.status.code(), Some(2), "{never:?}");
    assert!(!any_escape(&never), "{never:?}");
}

/// A line that parses is refused by its validation, and the same flag colours that
/// refusal: the parsed value reaches the streams.
#[test]
fn a_parsed_line_colours_its_own_refusal_from_the_flag() {
    // `--dry-run` needs `--learn`: the line parses, and the validation refuses it.
    let lines: [&[&str]; 2] = [
        &["--color", "always", "check", "--dry-run"],
        &["check", "--dry-run", "--color", "always"],
    ];
    for (index, arguments) in lines.iter().enumerate() {
        let output = run(&format!("parsed-{index}"), arguments, &[]);
        assert_eq!(output.status.code(), Some(2), "{arguments:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{arguments:?}: {output:?}");
        assert!(coloured(&output), "{arguments:?}: {output:?}");
    }
    let never = run(
        "parsed-never",
        &["--color", "never", "check", "--dry-run"],
        &[("CLICOLOR_FORCE", "1")],
    );
    assert!(!any_escape(&never), "{never:?}");
}

/// A bad value exits `2`, lists the three words, and names the nearest one as the fix.
/// It renders with `auto`, so only the environment decides its colour.
#[test]
fn a_bad_value_lists_the_words_and_names_the_nearest_one() {
    let spaced = run("bad-value", &["--color", "alwys", "dev"], &[]);
    assert_eq!(spaced.status.code(), Some(2), "{spaced:?}");
    assert!(spaced.stdout.is_empty(), "{spaced:?}");
    assert_eq!(
        String::from_utf8_lossy(&spaced.stderr),
        "error: `--color` wants one of auto, always, never, not `alwys`\n  fix: blastit --color always dev\n",
    );

    let inline = run("bad-value-inline", &["--color=alwys", "dev"], &[]);
    assert_eq!(inline.status.code(), Some(2), "{inline:?}");
    assert_eq!(
        String::from_utf8_lossy(&inline.stderr),
        "error: `--color` wants one of auto, always, never, not `alwys`\n  fix: blastit --color=always dev\n",
    );

    let no_near_word = run("bad-value-word", &["--color=sometimes"], &[]);
    assert_eq!(no_near_word.status.code(), Some(2), "{no_near_word:?}");
    assert!(
        String::from_utf8_lossy(&no_near_word.stderr).contains("auto, always, never"),
        "{no_near_word:?}"
    );

    // The refusal of a bad value renders with `auto`: CLICOLOR_FORCE colours it.
    let forced = run(
        "bad-value-forced",
        &["--color", "alwys", "dev"],
        &[("CLICOLOR_FORCE", "1")],
    );
    assert!(coloured(&forced), "{forced:?}");
}

/// On a real terminal with no variable, the refusal is coloured; `--color never` on the
/// same terminal is not.
#[test]
fn a_terminal_colours_the_refusal_unless_the_flag_says_never() {
    let coloured_on_terminal = on_terminal(
        "pty-default",
        &["dev", "--port", "x"],
        None,
        &[("TERM", "xterm")],
    );
    assert_eq!(
        coloured_on_terminal.status.code(),
        Some(2),
        "{coloured_on_terminal:?}"
    );
    assert!(
        String::from_utf8_lossy(&coloured_on_terminal.stdout).contains(RED_ERROR),
        "{coloured_on_terminal:?}"
    );

    let never_on_terminal = on_terminal(
        "pty-never",
        &["--color", "never", "dev", "--port", "x"],
        None,
        &[("TERM", "xterm")],
    );
    assert_eq!(
        never_on_terminal.status.code(),
        Some(2),
        "{never_on_terminal:?}"
    );
    assert!(
        !never_on_terminal.stdout.contains(&0x1b),
        "{never_on_terminal:?}"
    );
}

/// The `--preset` refusal: its sentence is 83 columns long, so it must wrap at any width
/// under 90. Its `fix:` line never wraps.
const PRESET_LINE: [&str; 5] = ["--color", "never", "--preset", "digitalocean-paas", "dev"];

/// At 100 columns the prose fills toward the 80-column cap (`cli-ux.md` §5.2 and R3:
/// prose never runs past 80), so its first line is well past 70 columns and the
/// sentence still wraps onto a second line. At 40 columns every line fits 40.
#[test]
fn a_terminal_width_wraps_the_refusal_when_columns_is_unset() {
    let wide = on_terminal(
        "pty-cols-100",
        &PRESET_LINE,
        Some(100),
        &[("TERM", "xterm")],
    );
    assert_eq!(wide.status.code(), Some(2), "{wide:?}");
    let lines = terminal_lines(&wide);
    assert!(
        lines.iter().any(|line| line.chars().count() > 70),
        "at 100 columns the prose fills toward 80: {lines:?}"
    );
    assert!(
        lines.iter().all(|line| line.chars().count() <= 80),
        "prose never runs past 80: {lines:?}"
    );
    // Two prose lines and the `fix:` line: the sentence wrapped, it did not stop at 80.
    assert!(
        lines.len() >= 3,
        "the sentence wraps onto a second line: {lines:?}"
    );

    let narrow = on_terminal("pty-cols-40", &PRESET_LINE, Some(40), &[("TERM", "xterm")]);
    assert_eq!(narrow.status.code(), Some(2), "{narrow:?}");
    let lines = terminal_lines(&narrow);
    assert!(
        lines.iter().all(|line| line.chars().count() <= 40),
        "at 40 columns every line fits 40: {lines:?}"
    );
    assert!(lines.len() >= 4, "the prose wraps at 40: {lines:?}");
}

/// `COLUMNS` beats the terminal's own size, as R19 orders them.
#[test]
fn columns_beats_the_terminal_size() {
    let output = on_terminal(
        "pty-columns-wins",
        &PRESET_LINE,
        Some(100),
        &[("TERM", "xterm"), ("COLUMNS", "40")],
    );
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let lines = terminal_lines(&output);
    assert!(
        lines.iter().all(|line| line.chars().count() <= 40),
        "COLUMNS=40 wins over a 100-column terminal: {lines:?}"
    );
}
