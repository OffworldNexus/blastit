//! The command line of `blastit-lsp` (`cli-ux.md` §4.4, §5.7): `--version` and `--help`,
//! and nothing else.
//!
//! No argument is the session, and it prints **nothing** before it: an editor reads
//! this stream as the protocol. Every other invocation is answered here, as text for
//! each stream, so this module does no I/O and reads no environment. The caller decides
//! what each stream may show ([`Caps`]) and writes the [`Answer`]. The page is the one
//! `blastit lsp --help` prints too, so its content is written once, here.

use std::ffi::OsString;

use blastit_term::blocks::{Refusal, plain};
use blastit_term::caps::Caps;
use blastit_term::help::HelpPage;
use clap::Parser;
use clap::error::{ContextKind, ContextValue, Error, ErrorKind};

/// The program's name, as its page, its refusals and its fixes spell it.
const NAME: &str = "blastit-lsp";

/// The page's first line, after `name:`. `blastit lsp --help` shows the same words.
const PURPOSE: &str = "language server for Blastfiles, which an editor spawns";

/// The page's description. Its first sentence is the one `blastit lsp --help` has always
/// carried, so a reader who knows that page finds the same words here.
const DESCRIPTION: &str = "Reads LSP messages on stdin and answers on stdout, for an editor to \
    spawn. It opens no file, reads no BLASTIT_* variable and holds no privilege. Run by hand, \
    it waits for an editor's messages, so it prints nothing of its own.";

/// The fix of every refusal that has no nearer command: the page itself.
const HELP_FIX: &str = "blastit-lsp --help";

/// The flags `blastit-lsp` takes. It has no positional argument, because its stdin is the
/// protocol. The field docs are clap's own help text and are never printed: the page comes
/// from [`help_page`].
#[derive(Debug, Parser)]
#[command(
    name = "blastit-lsp",
    disable_help_flag = true,
    disable_help_subcommand = true,
    disable_version_flag = true
)]
struct LspCli {
    /// show this help
    #[arg(short = 'h', long)]
    help: bool,
    /// print the version
    #[arg(short = 'V', long)]
    version: bool,
}

/// What an invocation with arguments answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// No argument: the session runs, and nothing is printed before it.
    Session,
    /// What each stream carries, and the exit status.
    Reply {
        /// The text for stdout: the page, the version line, or nothing.
        stdout: String,
        /// The text for stderr: a refusal, or nothing.
        stderr: String,
        /// `0` for a page or a version, `2` for a usage mistake.
        status: u8,
    },
}

/// The page of the command named `name`. `blastit-lsp` passes its own name, and
/// `blastit` passes `blastit lsp`; the usage line is the only other difference.
pub fn help_page(name: &str) -> HelpPage {
    let mut page = HelpPage::new(name, PURPOSE);
    page.describe(DESCRIPTION);
    page.usage(&format!("{name} [OPTIONS]"));
    page.option("-h, --help", "show this help");
    page.option("-V, --version", "print the version");
    page.example(name, "started by the editor, on stdin and stdout");
    page.example(&format!("{name} --help"), "this page");
    page.exit_code("0 after shutdown, version or help");
    page.exit_code("1 the client vanished");
    page.exit_code("2 usage");
    page.see_also("blastit dev --help");
    page.see_also("https://offworldnexus.github.io/blastit/");
    page
}

/// Answers `args`, the arguments after the program name: `stdout` and `stderr` are what
/// each stream may show, decided by the caller.
///
/// `--help` wins wherever it stands, even beside a mistake, as in `blastit`. `--version`
/// alone is the one line `--version` prints. Anything else is a refusal on stderr with
/// exit `2`, and nothing on stdout.
pub fn answer(args: &[OsString], stdout: Caps, stderr: Caps) -> Answer {
    if args.is_empty() {
        return Answer::Session;
    }
    let words = std::iter::once(OsString::from(NAME)).chain(args.iter().cloned());
    match LspCli::try_parse_from(words) {
        Ok(cli) => admit(&cli, args, stdout, stderr),
        Err(_) if help_asked(args) => page_reply(stdout),
        Err(error) => refusal_reply(&refuse(&error, args), stderr),
    }
}

/// The answer to a line clap accepted: the page, the version, or a refusal.
fn admit(cli: &LspCli, args: &[OsString], stdout: Caps, stderr: Caps) -> Answer {
    if cli.help {
        return page_reply(stdout);
    }
    if cli.version {
        if args.len() == 1 {
            return Answer::Reply {
                stdout: format!("{}\n", version_line()),
                stderr: String::new(),
                status: 0,
            };
        }
        let what = "`--version` prints the version and takes nothing else";
        let fix = "blastit-lsp --version";
        return refusal_reply(&plain(what, None, Some(fix)), stderr);
    }
    // Clap accepts a bare `--`, the one argument left that names nothing.
    let what = "blastit-lsp takes no argument";
    refusal_reply(&plain(what, None, Some(HELP_FIX)), stderr)
}

/// Whether the line asks for the page by either spelling, anywhere on it.
fn help_asked(args: &[OsString]) -> bool {
    args.iter()
        .any(|arg| matches!(arg.to_str(), Some("-h" | "--help")))
}

/// The page, on stdout, with exit `0`.
fn page_reply(stdout: Caps) -> Answer {
    Answer::Reply {
        stdout: help_page(NAME).render(stdout),
        stderr: String::new(),
        status: 0,
    }
}

/// A refusal on stderr, with exit `2` and nothing on stdout.
fn refusal_reply(refusal: &Refusal, stderr: Caps) -> Answer {
    Answer::Reply {
        stdout: String::new(),
        stderr: refusal.render(stderr),
        status: 2,
    }
}

/// The refusal for one clap error. Clap's own text is never printed. An argument that is
/// not UTF-8 is named as such first, because clap would show it lossily as a flag.
fn refuse(error: &Error, args: &[OsString]) -> Refusal {
    if args.iter().any(|arg| arg.to_str().is_none()) {
        return plain("an argument is not valid UTF-8", None, Some(HELP_FIX));
    }
    match error.kind() {
        ErrorKind::UnknownArgument => unknown(error, args),
        _ => plain(
            "blastit-lsp does not accept this command line",
            None,
            Some(HELP_FIX),
        ),
    }
}

/// A flag that is not one of the two, or a word where no argument belongs. The fix is the
/// line as typed with the token replaced by the flag clap suggests, or the page.
fn unknown(error: &Error, args: &[OsString]) -> Refusal {
    let token = text_of(error, ContextKind::InvalidArg).unwrap_or_default();
    if !token.starts_with('-') {
        let what = format!("{NAME} takes no argument `{token}`");
        return plain(&what, None, Some(HELP_FIX));
    }
    let fix = text_of(error, ContextKind::SuggestedArg)
        .map(|suggested| fixed_line(args, &token, &suggested))
        .unwrap_or_else(|| HELP_FIX.to_owned());
    plain(&format!("{NAME} has no flag `{token}`"), None, Some(&fix))
}

/// The line as typed, with every word that starts with `token` given `suggested` in its
/// place: `--versoin=1` becomes `--version=1`, so the fix can be pasted as it is.
fn fixed_line(args: &[OsString], token: &str, suggested: &str) -> String {
    let mut words = vec![NAME.to_owned()];
    for arg in args {
        let word = arg.to_string_lossy();
        words.push(match word.strip_prefix(token) {
            Some(rest) => format!("{suggested}{rest}"),
            None => word.into_owned(),
        });
    }
    words.join(" ")
}

/// The text of one context clap attaches to an error, when it has one.
fn text_of(error: &Error, kind: ContextKind) -> Option<String> {
    match error.get(kind)? {
        ContextValue::String(value) => Some(value.clone()),
        ContextValue::Strings(values) => values.first().cloned(),
        ContextValue::StyledStr(value) => Some(value.to_string()),
        ContextValue::StyledStrs(values) => values.first().map(ToString::to_string),
        _ => None,
    }
}

/// The one line `--version` prints: this package's own version, which is the same
/// `CARGO_PKG_VERSION` the capability document's `serverInfo` carries, so a probe of the
/// binary and a probe of the protocol cannot disagree (§2.3).
fn version_line() -> String {
    format!("{NAME} {}", env!("CARGO_PKG_VERSION"))
}
