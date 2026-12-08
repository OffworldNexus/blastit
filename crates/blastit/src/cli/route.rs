//! Which grammar a command line belongs to, and what it answers (`cli-ux.md` §4.4).
//!
//! The first word decides a public command. Otherwise an argument whose key is
//! `--stage` or `--role` selects the internal grammar, as the process tree always
//! spells them, and anything else is public. Parsing is pure: no file, no
//! environment and no output. [`super::main`] acts on the answer.

use std::ffi::OsString;

use blastit_term::blocks::{Code, Refusal};
use blastit_term::caps::ColorChoice;
use clap::{CommandFactory, Parser, ValueEnum};

use super::args::{CheckArgs, Cli, ColorArg, Public, ShellArg};
use super::completions;
use super::help::Topic;
use super::reexec::Reexec;
use super::refuse::{self, Grammar, shell};
use crate::config::MANIFEST_ENV;

/// The exit status of a refused public command line (`cli-ux.md` §5.7).
pub(super) const USAGE_EXIT: u8 = 2;

/// The exit status of a refused internal command line, as the process tree expects.
pub(super) const INTERNAL_EXIT: u8 = 1;

/// What a command line asks for.
pub(super) enum Route {
    /// Stdout, then exit `0`: help, the version or a completion script. The text ends in a
    /// newline, and is written as it is.
    Print(String),
    /// A public command, parsed and validated.
    Public(Cli),
    /// An internal image, parsed and validated.
    Internal(Reexec),
    /// Stderr, then exit with `exit`.
    Refuse { refusal: Refusal, exit: u8 },
}

/// The route of `argv`: the arguments, without the program name.
pub(super) fn route(argv: &[OsString]) -> Route {
    let help_asked = help_before_terminator(argv);
    if first_is_public(argv) || !argv.iter().any(is_internal_key) {
        public(argv, help_asked)
    } else {
        internal(argv, help_asked)
    }
}

/// The `--color` value of a command line, before any output exists: the flag of a line
/// that parses, and the flag found in a line that does not, so a refusal of some other
/// word still honours `--color`. A bad value reads as `auto`.
pub(super) fn colour_choice(argv: &[OsString]) -> ColorChoice {
    match Cli::try_parse_from(words(argv)) {
        Ok(cli) => cli.global.color.map_or(ColorChoice::Auto, |color| color.0),
        Err(_) => partial_colour_choice(argv),
    }
}

/// The `--color` value of a line clap cannot parse. clap stops at its first error, so
/// a flag after that error is not reached: the words before any `--` are scanned for
/// `--color VALUE` and `--color=VALUE` instead, and the last one wins, as in clap. The
/// value is read by clap's own value list.
fn partial_colour_choice(argv: &[OsString]) -> ColorChoice {
    let mut choice = ColorChoice::Auto;
    // The raw argv is indexed, so `argv[index + 1]` is the word after the flag, and a
    // word that is not UTF-8 is skipped where it stands.
    for (index, word) in argv.iter().enumerate() {
        let Some(word) = word.to_str() else { continue };
        if word == "--" {
            break;
        }
        let value = match word {
            "--color" => argv
                .get(index + 1)
                .and_then(|next| next.to_str())
                .unwrap_or(""),
            other => match other.strip_prefix("--color=") {
                Some(value) => value,
                None => continue,
            },
        };
        choice = ColorArg::from_str(value, false).map_or(ColorChoice::Auto, |color| color.0);
    }
    choice
}

/// The public grammar: parse, then the rules that span arguments.
fn public(argv: &[OsString], help_asked: bool) -> Route {
    match Cli::try_parse_from(words(argv)) {
        Ok(cli) => admit(cli, argv),
        // `--help` wins wherever it stands, even beside a mistake (`A-8`).
        Err(_) if help_asked => print(topic_on_line(argv)),
        Err(error) => refused(
            refuse::refusal(&error, argv, &Cli::command(), Grammar::Public),
            USAGE_EXIT,
        ),
    }
}

/// The internal grammar: parse, then its own rules. Its refusals exit `1`.
fn internal(argv: &[OsString], help_asked: bool) -> Route {
    match Reexec::try_parse_from(words(argv)) {
        Ok(reexec) => match reexec.validate() {
            Ok(()) => Route::Internal(reexec),
            Err(what) => refused(refuse::plain(&what, None, None), INTERNAL_EXIT),
        },
        Err(_) if help_asked => print(Topic::Production),
        Err(error) => refused(
            refuse::refusal(&error, argv, &Reexec::command(), Grammar::Internal),
            INTERNAL_EXIT,
        ),
    }
}

/// A parsed public line: help, the version, a refusal, or the command itself.
fn admit(cli: Cli, argv: &[OsString]) -> Route {
    if let Some(Public::Help(args)) = &cli.command {
        return help_word(args.command.as_deref());
    }
    if help_flag(&cli) {
        return print(selected(&cli));
    }
    // clap may take a repeated flag without complaint, which is a mistake all the same.
    if let Some(refusal) = refuse::repeated_refusal(argv, &Cli::command()) {
        return refused(refusal, USAGE_EXIT);
    }
    if let Some(refusal) = verbosity_refusal(&cli, argv) {
        return refused(refusal, USAGE_EXIT);
    }
    if cli.version {
        if argv.len() == 1 {
            return print_text(&format!("blastit {}", env!("CARGO_PKG_VERSION")));
        }
        let what = "`-V` prints the version and takes nothing else";
        return refused(
            refuse::plain(what, None, Some("blastit --version")),
            USAGE_EXIT,
        );
    }
    if let Some(refusal) = validate(&cli, argv) {
        return refused(refusal, USAGE_EXIT);
    }
    // A completion script is answered here, like help: no handoff and no configuration.
    match completions_shell(&cli) {
        Some(kind) => Route::Print(completions::script(kind)),
        None => Route::Public(cli),
    }
}

/// The shell a valid `completions` line asks a script for.
fn completions_shell(cli: &Cli) -> Option<ShellArg> {
    match &cli.command {
        Some(Public::Completions(args)) => args.shell,
        _ => None,
    }
}

/// `-q` and `-v` say opposite things, so a line that has both is refused. The fix is the
/// line without `-q`, the flag the person is told to drop (`cli-ux.md` §4.5).
fn verbosity_refusal(cli: &Cli, argv: &[OsString]) -> Option<Refusal> {
    if !(cli.global.quiet && cli.global.verbose) {
        return None;
    }
    let fix =
        refuse::without_flag(argv, "--quiet", 'q').unwrap_or_else(|| "blastit --help".to_string());
    Some(refuse::plain(
        "`-q` and `-v` cannot be used together",
        None,
        Some(&fix),
    ))
}

/// The rules that span arguments of a public line.
fn validate(cli: &Cli, argv: &[OsString]) -> Option<Refusal> {
    let Some(command) = &cli.command else {
        return has_terminator(argv).then(|| {
            refuse::plain(
                "blastit takes no argument after `--`",
                None,
                Some("blastit --help"),
            )
        });
    };
    if cli.preset.is_some() {
        let what = format!(
            "`--preset` is only for `blastit` (production); `blastit {}` ignores BLASTIT_PRESET",
            name_of(command)
        );
        return Some(refuse::plain(&what, None, Some("blastit --help")));
    }
    match command {
        Public::Check(args) => check_rules(args),
        Public::Help(_) => None,
        Public::Completions(args) if args.shell.is_none() => Some(shell::missing()),
        other if has_terminator(argv) => {
            let name = name_of(other);
            let what = format!("blastit {name} takes no argument after `--`");
            let fix = format!("blastit {name} --help");
            Some(refuse::plain(&what, None, Some(&fix)))
        }
        _ => None,
    }
}

/// The rules of `blastit check`: `--dry-run` needs `--learn`, and the harness's own
/// flags may not go to the tests.
fn check_rules(args: &CheckArgs) -> Option<Refusal> {
    if args.dry_run && !args.learn {
        return Some(refuse::plain(
            "`--dry-run` is only valid with `--learn`",
            None,
            Some("blastit check --learn --dry-run"),
        ));
    }
    for argument in &args.test_args {
        if argument == "--blastit-manifest" || argument.starts_with("--blastit-manifest=") {
            let what = format!(
                "pytest arguments must not include `--blastit-manifest`: set {MANIFEST_ENV} or put `Blastfile` in the working directory"
            );
            return Some(refuse::plain(&what, None, Some("blastit check --help")));
        }
        if argument == "--blastit-live-server" || argument.starts_with("--blastit-live-server=") {
            let what = "pytest arguments must not include `--blastit-live-server`: `blastit check` provides the server";
            return Some(refuse::plain(what, None, Some("blastit check --help")));
        }
    }
    None
}

/// `blastit help [COMMAND]`: the page, or a refusal for a word that is no command.
fn help_word(command: Option<&str>) -> Route {
    match command {
        None => print(Topic::Production),
        Some(name) => match Topic::named(name) {
            Some(topic) => print(topic),
            None => refused(
                refuse::plain(
                    &format!("blastit has no command `{name}`"),
                    None,
                    Some("blastit --help"),
                ),
                USAGE_EXIT,
            ),
        },
    }
}

/// The name a command has on the line, for the words of a refusal.
fn name_of(command: &Public) -> &'static str {
    match command {
        Public::Dev(_) => "dev",
        Public::Check(_) => "check",
        Public::Fmt(_) => "fmt",
        Public::Lsp(_) => "lsp",
        Public::Completions(_) => "completions",
        Public::Help(_) => "help",
    }
}

/// Whether `--help` or `-h` was given, at the top or on the command.
fn help_flag(cli: &Cli) -> bool {
    cli.help
        || match &cli.command {
            Some(Public::Dev(args)) => args.help,
            Some(Public::Check(args)) => args.help,
            Some(Public::Fmt(args)) => args.help,
            Some(Public::Lsp(args)) => args.help,
            Some(Public::Completions(args)) => args.help,
            Some(Public::Help(_)) | None => false,
        }
}

/// The topic a parsed line asks help for: its command, or production.
fn selected(cli: &Cli) -> Topic {
    match &cli.command {
        None | Some(Public::Help(_)) => Topic::Production,
        Some(Public::Dev(_)) => Topic::Dev,
        Some(Public::Check(_)) => Topic::Check,
        Some(Public::Fmt(_)) => Topic::Fmt,
        Some(Public::Lsp(_)) => Topic::Lsp,
        Some(Public::Completions(_)) => Topic::Completions,
    }
}

/// The topic of a line clap could not parse, read from its first words.
fn topic_on_line(argv: &[OsString]) -> Topic {
    let first = argv.first().and_then(|word| word.to_str());
    let named = match first {
        Some("help") => argv.get(1).and_then(|word| word.to_str()),
        other => other,
    };
    named.and_then(Topic::named).unwrap_or(Topic::Production)
}

/// Whether the first word names a public command.
fn first_is_public(argv: &[OsString]) -> bool {
    argv.first()
        .and_then(|word| word.to_str())
        .is_some_and(|word| {
            matches!(
                word,
                "dev" | "check" | "test" | "fmt" | "lsp" | "completions" | "help"
            )
        })
}

/// Whether an argument's key is one the internal grammar owns.
fn is_internal_key(word: &OsString) -> bool {
    word.to_str().is_some_and(|word| {
        let key = word.split_once('=').map_or(word, |(key, _)| key);
        matches!(key, "--stage" | "--role")
    })
}

/// Whether `-h` or `--help` appears before a `--`.
fn help_before_terminator(argv: &[OsString]) -> bool {
    argv.iter()
        .take_while(|word| word.to_str() != Some("--"))
        .any(|word| matches!(word.to_str(), Some("-h" | "--help")))
}

/// Whether a `--` appears anywhere on the line.
fn has_terminator(argv: &[OsString]) -> bool {
    argv.iter().any(|word| word.to_str() == Some("--"))
}

/// `argv` with the program name in front, as clap reads it.
fn words(argv: &[OsString]) -> Vec<OsString> {
    std::iter::once(OsString::from("blastit"))
        .chain(argv.iter().cloned())
        .collect()
}

/// The stdout text of a topic: its help page, with a newline at the end.
fn print(topic: Topic) -> Route {
    print_text(&topic.text())
}

/// The stdout text for `text`, with a newline at the end.
fn print_text(text: &str) -> Route {
    Route::Print(Code::new(text).render())
}

/// A refusal with its exit status.
fn refused(refusal: Refusal, exit: u8) -> Route {
    Route::Refuse { refusal, exit }
}
