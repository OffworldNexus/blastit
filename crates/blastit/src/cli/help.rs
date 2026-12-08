//! The help pages of the public commands (`cli-ux.md` §1.2, §5.2). Every page is a
//! [`HelpPage`] of `blastit-term`, built here from the clap model of [`Cli`] and the
//! [`CommandDoc`] that sits next to each grammar. The caller renders it with the
//! capabilities of stdout. A flag, its meaning and its place in the usage come from the
//! definition clap parses with, so a page cannot name a flag the parser does not take,
//! and no internal flag can appear: `Reexec` is not in this model.

use blastit_term::help::HelpPage;
use clap::builder::StyledStr;
use clap::{Arg, ArgAction, Command, CommandFactory};

use super::args::{
    CHECK_DOC, COMPLETIONS_DOC, Cli, CommandDoc, DEV_DOC, FMT_DOC, HELP_DOC, TOP_DOC,
};
use crate::config::preset_names;

/// The meaning of the production row, the command a container runs with no arguments.
const NONE_MEANING: &str = "serve in production: needs root or capabilities, fails closed";

/// The page a command word asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Topic {
    /// The top-level page: `blastit --help`, `blastit -h` and `blastit help`.
    Production,
    /// `blastit dev`.
    Dev,
    /// `blastit check`, and its alias `test`.
    Check,
    /// `blastit fmt`.
    Fmt,
    /// `blastit lsp`.
    Lsp,
    /// `blastit completions`.
    Completions,
    /// `blastit help`.
    Help,
}

impl Topic {
    /// The topic a command word names, as typed. `test` is `check`.
    pub(super) fn named(word: &str) -> Option<Self> {
        match word {
            "blastit" => Some(Self::Production),
            "dev" => Some(Self::Dev),
            "check" | "test" => Some(Self::Check),
            "fmt" => Some(Self::Fmt),
            "lsp" => Some(Self::Lsp),
            "completions" => Some(Self::Completions),
            "help" => Some(Self::Help),
            _ => None,
        }
    }

    /// The subcommand the page describes. `None` is the top-level page.
    fn command(self) -> Option<&'static str> {
        match self {
            Self::Production => None,
            Self::Dev => Some("dev"),
            Self::Check => Some("check"),
            Self::Fmt => Some("fmt"),
            Self::Lsp => Some("lsp"),
            Self::Completions => Some("completions"),
            Self::Help => Some("help"),
        }
    }

    /// The examples, exit codes and "see also" of the page. `None` for `lsp`: its page
    /// is the command line of `blastit-lsp`, which writes it (`cli-ux.md` §4.4).
    fn doc(self) -> Option<&'static CommandDoc> {
        match self {
            Self::Production => Some(&TOP_DOC),
            Self::Dev => Some(&DEV_DOC),
            Self::Check => Some(&CHECK_DOC),
            Self::Fmt => Some(&FMT_DOC),
            Self::Lsp => None,
            Self::Completions => Some(&COMPLETIONS_DOC),
            Self::Help => Some(&HELP_DOC),
        }
    }
}

/// The page of `topic`, from the command model. The caller renders it.
pub(super) fn page(topic: Topic) -> HelpPage {
    let root = Cli::command();
    let subcommand = topic
        .command()
        .and_then(|name| root.find_subcommand(name).map(|command| (name, command)));
    match (subcommand, topic.doc()) {
        // The same page `blastit-lsp --help` prints, with this command's name.
        (_, None) => blastit_lsp::help_page("blastit lsp"),
        (Some((name, command)), Some(doc)) => build(command, &format!("blastit {name}"), doc),
        (None, Some(doc)) => build(&root, "blastit", doc),
    }
}

/// The page of one command: its purpose, description, usage, rows and documentation.
/// The top-level command is the one that has subcommands, and it lists them.
fn build(command: &Command, name: &str, doc: &CommandDoc) -> HelpPage {
    let top = command.has_subcommands();
    let mut page = HelpPage::new(name, &text_of(command.get_about()));
    for paragraph in description(command) {
        page.describe(&paragraph);
    }
    for line in usage_lines(command, name, top) {
        page.usage(&line);
    }
    if top {
        for sub in command.get_subcommands().filter(|sub| !sub.is_hide_set()) {
            page.command(&command_cell(sub), &text_of(sub.get_about()));
        }
        page.command("(none)", NONE_MEANING);
    }
    for arg in command.get_arguments().filter(|arg| option_shown(arg, top)) {
        page.option(&spelling(arg), &meaning(arg));
    }
    for (line, comment) in doc.examples {
        page.example(line, comment);
    }
    for code in doc.exit_codes {
        page.exit_code(code);
    }
    for item in doc.see_also {
        page.see_also(item);
    }
    page
}

/// Whether an argument is listed: not hidden, and on the top-level page or not global.
/// The global flags are listed once, on the top-level page.
fn option_shown(arg: &Arg, top: bool) -> bool {
    !arg.is_hide_set() && (top || !arg.is_global_set())
}

/// The usage line of `command`, then one line per alias of it (`cli-ux.md` §5.2).
fn usage_lines(command: &Command, name: &str, top: bool) -> Vec<String> {
    let tail = usage_tail(command, top);
    let mut lines = vec![format!("{name} {tail}").trim_end().to_string()];
    for alias in command.get_visible_aliases() {
        let line = format!("blastit {alias} {tail}   (the same command)");
        lines.push(line.trim_end().to_string());
    }
    lines
}

/// What follows the command word on a usage line: `[OPTIONS]`, then the positional
/// arguments, then `[COMMAND]` on the top-level page.
fn usage_tail(command: &Command, top: bool) -> String {
    let mut parts = Vec::new();
    if command
        .get_arguments()
        .any(|arg| !arg.is_positional() && option_shown(arg, top))
    {
        parts.push("[OPTIONS]".to_string());
    }
    parts.extend(
        command
            .get_arguments()
            .filter(|arg| arg.is_positional() && !arg.is_hide_set())
            .map(positional_token),
    );
    if top {
        parts.push("[COMMAND]".to_string());
    }
    parts.join(" ")
}

/// A positional argument on a usage line: `<NAME>` when required, `[NAME]` when not,
/// with `-- ` before the arguments that follow `--`, and `...` for a list.
fn positional_token(arg: &Arg) -> String {
    let dots = if matches!(arg.get_action(), ArgAction::Append) {
        "..."
    } else {
        ""
    };
    let dashes = if arg.is_last_set() { "-- " } else { "" };
    let inner = format!("{dashes}{}{dots}", value_of(arg));
    if arg.is_required_set() {
        format!("<{inner}>")
    } else {
        format!("[{inner}]")
    }
}

/// The name a value is shown by: the argument's value name.
fn value_of(arg: &Arg) -> String {
    arg.get_value_names()
        .and_then(|names| names.first())
        .map_or_else(|| "VALUE".to_string(), |name| name.to_string())
}

/// The spelling of an option in the options table, such as `-h, --help` or
/// `--port N`, or of a positional argument, such as `-- TEST_ARGS`.
fn spelling(arg: &Arg) -> String {
    if arg.is_positional() {
        let value = value_of(arg);
        return if arg.is_last_set() {
            format!("-- {value}")
        } else {
            value
        };
    }
    let mut out = String::new();
    if let Some(short) = arg.get_short() {
        out.push('-');
        out.push(short);
    }
    if let Some(long) = arg.get_long() {
        out.push_str(if out.is_empty() { "" } else { ", " });
        out.push_str("--");
        out.push_str(long);
    }
    if arg.get_action().takes_values() {
        out.push(' ');
        out.push_str(&value_of(arg));
    }
    out
}

/// The meaning of an option: its help, with the production presets named on
/// `--preset`, which the build knows and the help cannot.
fn meaning(arg: &Arg) -> String {
    if arg.get_long() == Some("preset") {
        return format!(
            "production defaults for a platform: {} (also BLASTIT_PRESET)",
            preset_names().join(", ")
        );
    }
    text_of(arg.get_help())
}

/// The paragraphs of a command's description: its long help, without the first
/// paragraph, which is its purpose.
fn description(command: &Command) -> Vec<String> {
    let about = text_of(command.get_about());
    let about = about.trim_end_matches('.');
    text_of(command.get_long_about())
        .split("\n\n")
        .map(str::trim)
        .filter(|paragraph| !paragraph.is_empty() && paragraph.trim_end_matches('.') != about)
        .map(str::to_string)
        .collect()
}

/// The left cell of a command row: its name, then its visible aliases.
fn command_cell(sub: &Command) -> String {
    let mut cell = sub.get_name().to_string();
    for alias in sub.get_visible_aliases() {
        cell.push_str(", ");
        cell.push_str(alias);
    }
    cell
}

/// The plain text of a styled help string, empty when there is none.
fn text_of(styled: Option<&StyledStr>) -> String {
    styled.map(ToString::to_string).unwrap_or_default()
}
