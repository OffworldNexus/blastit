//! `blastit completions bash|zsh|fish`, against the real binary (`cli-ux.md` §4.4, R11).
//!
//! The scripts are checked by the shells that load them, each inside the shell itself.
//! The bash test runs in the default `cargo test` (bash exists on every host this suite
//! runs on). The fish and zsh tests are `#[ignore]`d, so a dev host without them stays
//! green on `make fast-check`: `make completions-shells` runs exactly those two with
//! `--ignored`, and it fails by name when fish or zsh is missing. The `ci.yml` `test`
//! job installs `fish zsh` and runs that target. Each shell must answer `--version` on
//! `PATH`, and a missing one fails its test by name (`require`), never a skip. The
//! zsh script's header is also checked on its own, with no shell needed.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::os::unix::fs::symlink;
use std::process::{Command, Output, Stdio};

use blastit_testkit::scratch::Scratch;

/// The binary cargo built for this suite.
const BINARY: &str = env!("CARGO_BIN_EXE_blastit");

/// Tokens of the internal grammar: no script may offer any of them.
const INTERNAL: [&str; 5] = ["--stage", "--role", "--config-fd", "--seccomp", "--dev-"];

/// The refusal of a missing shell, byte for byte.
const NEEDS_SHELL: &str =
    "error: `blastit completions` wants one of bash, zsh, fish\n  fix: blastit completions bash\n";

/// The refusal of a shell that is not one of the three, byte for byte.
const UNKNOWN_SHELL: &str = "error: `blastit completions` wants one of bash, zsh, fish, not `nope`\n  fix: blastit completions bash\n";

/// The refusal of a shell that is one edit away from `fish`: its fix names that shell.
const NEAR_SHELL: &str = "error: `blastit completions` wants one of bash, zsh, fish, not `fsh`\n  fix: blastit completions fish\n";

/// Drives the bash script the way bash does: it sets the completion variables, then
/// calls the function with the command, the word being completed and the word before
/// it. The arguments are the script path, the index of the word, and the words.
const DRIVER: &str = r#"
source "$1" || exit 3
COMP_CWORD=$2
shift 2
COMP_WORDS=("$@")
COMP_LINE="${COMP_WORDS[*]}"
COMP_POINT=${#COMP_LINE}
COMPREPLY=()
_blastit "${COMP_WORDS[0]}" "${COMP_WORDS[COMP_CWORD]}" "${COMP_WORDS[COMP_CWORD-1]}" || exit 4
printf '%s\n' "${COMPREPLY[@]}"
"#;

/// Runs the binary with an empty environment, the host's `PATH` and no colour.
fn run(scratch: &Scratch, arguments: &[&str]) -> Output {
    Command::new(BINARY)
        .args(arguments)
        .current_dir(scratch.path())
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/local/bin")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .output()
        .expect("run the blastit binary")
}

/// The script `blastit completions SHELL` prints. It must succeed with nothing on
/// stderr and no escape code, because a script is read by a shell, not a terminal.
fn script(shell: &str) -> String {
    let scratch = Scratch::private(&std::env::temp_dir(), "e2e", &format!("script-{shell}"));
    let output = run(&scratch, &["completions", shell]);
    assert_eq!(output.status.code(), Some(0), "{shell}: {output:?}");
    assert!(output.stderr.is_empty(), "{shell} wrote stderr: {output:?}");
    assert!(
        !output.stdout.contains(&0x1b),
        "{shell} carries an escape code"
    );
    String::from_utf8(output.stdout).expect("a completion script is UTF-8")
}

/// Fails the test by name unless `shell` runs `--version` on the test's `PATH`. The
/// message names the package to install, so a red run says what the host lacks.
fn require(shell: &str) {
    let answered = Command::new(shell)
        .arg("--version")
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/local/bin")
        .stdin(Stdio::null())
        .output()
        .is_ok_and(|output| output.status.success());
    assert!(
        answered,
        "the `{shell}` shell is not installed: install it (apt install bash fish zsh) so the completion script can be loaded"
    );
}

/// The words of a line's completion, as the bash script offers them. `words` is the
/// line split at its spaces, and its last word is the one being completed (an empty
/// word when the line ends in a space).
fn bash_offers(words: &[&str]) -> Vec<String> {
    require("bash");
    let scratch = Scratch::private(&std::env::temp_dir(), "e2e", "bash");
    let path = scratch.path().join("blastit.bash");
    fs::write(&path, script("bash")).expect("write the bash script");
    let output = Command::new("bash")
        .arg("-c")
        .arg(DRIVER)
        .arg("bash")
        .arg(&path)
        .arg((words.len() - 1).to_string())
        .args(words)
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/local/bin")
        .output()
        .expect("run bash: the `bash` package must be installed for this check");
    assert_eq!(output.status.code(), Some(0), "{words:?}: {output:?}");
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|word| !word.is_empty())
        .map(str::to_string)
        .collect()
}

/// Every script loads with the public grammar only: exit `0`, a body, and not one
/// internal flag in it.
#[test]
fn every_script_offers_the_public_grammar_only() {
    for shell in ["bash", "zsh", "fish"] {
        let text = script(shell);
        assert!(!text.trim().is_empty(), "{shell}: an empty script");
        for token in INTERNAL {
            assert!(!text.contains(token), "{shell} offers `{token}`");
        }
    }
}

/// The zsh script has its `compdef` header, which needs no shell to check.
#[test]
fn the_zsh_script_starts_with_its_compdef_header() {
    let text = script("zsh");
    assert!(text.starts_with("#compdef blastit"), "{text:.80}");
}

/// zsh loads the script the way a `.zshrc` does: `compinit` first, then the script
/// sourced. Sourced (not autoloaded), the script's last line runs `compdef _blastit
/// blastit`, so `_comps[blastit]` names the function that completes the command.
#[test]
#[ignore = "needs fish and zsh: make completions-shells (apt install fish zsh)"]
fn zsh_loads_the_script_and_registers_its_completion() {
    require("zsh");
    let scratch = Scratch::private(&std::env::temp_dir(), "e2e", "zsh");
    let bin = scratch.path().join("bin");
    blastit_testkit::fs::create_dirs(&bin).expect("create the bin directory");
    symlink(BINARY, bin.join("blastit")).expect("link blastit onto PATH");
    let output = Command::new("zsh")
        .arg("-f")
        .arg("-c")
        .arg(
            "autoload -Uz compinit; compinit -u -d \"$HOME/.zcompdump\"; \
             source <(blastit completions zsh); print -r -- ${_comps[blastit]}",
        )
        .current_dir(scratch.path())
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("HOME", scratch.path())
        .stdin(Stdio::null())
        .output()
        .expect("spawn zsh, checked by `require` above");
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        stdout.lines().last().map(str::trim),
        Some("_blastit"),
        "{output:?}"
    );
}

/// Bash sources the script, and its function completes a command, a flag of a
/// command, a `--color` value and a `--preset` value.
#[test]
fn bash_completes_a_command_a_flag_and_the_values() {
    let check = bash_offers(&["blastit", "ch"]);
    assert!(check.iter().any(|word| word == "check"), "{check:?}");

    let dev = bash_offers(&["blastit", "dev", "--"]);
    assert!(dev.iter().any(|word| word == "--port"), "{dev:?}");
    assert!(!dev.iter().any(|word| word.contains("--stage")), "{dev:?}");

    let colour = bash_offers(&["blastit", "--color", ""]);
    for value in ["auto", "always", "never"] {
        assert!(colour.iter().any(|word| word == value), "{colour:?}");
    }

    let preset = bash_offers(&["blastit", "--preset", ""]);
    for name in ["digitalocean-paas", "compose-traefik"] {
        assert!(preset.iter().any(|word| word == name), "{preset:?}");
    }
}

/// Fish sources the script, and `complete -C` asks it for the command `blastit ch`. The
/// binary is put on `PATH` under its own name, through a symlink in the scratch
/// directory. The `fish` package must be installed for this check.
#[test]
#[ignore = "needs fish and zsh: make completions-shells (apt install fish zsh)"]
fn fish_loads_the_script_and_completes_a_command() {
    require("fish");
    let scratch = Scratch::private(&std::env::temp_dir(), "e2e", "fish");
    let bin = scratch.path().join("bin");
    blastit_testkit::fs::create_dirs(&bin).expect("create the bin directory");
    symlink(BINARY, bin.join("blastit")).expect("link blastit onto PATH");
    let output = Command::new("fish")
        .arg("-c")
        .arg("blastit completions fish | source; complete -C 'blastit ch'")
        .current_dir(scratch.path())
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("HOME", scratch.path())
        .stdin(Stdio::null())
        .output()
        .expect("spawn fish, checked by `require` above");
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout
            .lines()
            .any(|line| line.split('\t').next() == Some("check")),
        "{output:?}"
    );
}

/// A missing shell, an unknown one, and one that is near a shell name are each refused:
/// exit `2`, nothing on stdout, and one refusal that names the three shells and a fix
/// that runs. A near name's fix is the nearest shell.
#[test]
fn a_missing_or_unknown_shell_is_refused_with_the_shells_named() {
    let cases: [(&str, &[&str], &str); 3] = [
        ("missing", &["completions"], NEEDS_SHELL),
        ("unknown", &["completions", "nope"], UNKNOWN_SHELL),
        ("near", &["completions", "fsh"], NEAR_SHELL),
    ];
    for (tag, arguments, expected) in cases {
        let scratch = Scratch::private(&std::env::temp_dir(), "e2e", tag);
        let output = run(&scratch, arguments);
        assert_eq!(output.status.code(), Some(2), "{tag}: {output:?}");
        assert!(output.stdout.is_empty(), "{tag} wrote stdout: {output:?}");
        assert_eq!(String::from_utf8_lossy(&output.stderr), expected, "{tag}");
    }
}

/// `blastit completions --help` and `blastit help completions` print the page of the
/// command: its title first, then its usage, and exit `0`.
#[test]
fn the_completions_help_page_names_its_usage() {
    let scratch = Scratch::private(&std::env::temp_dir(), "e2e", "help");
    for arguments in [&["completions", "--help"][..], &["help", "completions"][..]] {
        let output = run(&scratch, arguments);
        assert_eq!(output.status.code(), Some(0), "{arguments:?}: {output:?}");
        assert!(
            output.stdout.starts_with(
                b"blastit completions: print shell completions for bash, zsh or fish\n"
            ),
            "{arguments:?}: {output:?}"
        );
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("Usage: blastit completions "),
            "{arguments:?}: {output:?}"
        );
    }
}
