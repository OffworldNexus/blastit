//! The public command line (`cli-ux.md` §4.4): `blastit [--preset NAME] [COMMAND] [ARGS]`.
//!
//! This is the only grammar a person types, and it has no field for an internal
//! flag (`--stage`, `--role`, the descriptors): those belong to
//! [`super::reexec::Reexec`], so suggestions, completions and help never see them.
//! Values are checked where clap reads them; the rules that span arguments are
//! checked in [`super::route`].
//!
//! The doc comments here are the help text (`cli-ux.md` §5.2): the first paragraph is
//! the meaning of a flag or the purpose of a command, and a later paragraph is the
//! description. They name no runtime. Each command's examples, exit codes and "see
//! also" sit in a [`CommandDoc`] next to its arguments.

use std::net::IpAddr;
use std::path::PathBuf;

use blastit_events::Level;
use blastit_term::caps::ColorChoice;
use clap::builder::PossibleValue;
use clap::{Args, Parser, Subcommand, ValueEnum};

use crate::config::Overrides;

/// What a command's help page adds to its clap metadata (`cli-ux.md` §5.2): examples,
/// exit codes and "see also". The rest of the page comes from the grammar itself.
#[derive(Debug, Clone, Copy)]
pub struct CommandDoc {
    /// Examples, each the command as typed and a one-line comment.
    pub examples: &'static [(&'static str, &'static str)],
    /// Each exit status with its meaning, such as `0 clean`.
    pub exit_codes: &'static [&'static str],
    /// Other pages and links, in the order they are shown.
    pub see_also: &'static [&'static str],
}

/// run each route of a web app in a sandbox with only its rights
///
/// Each route runs with only the rights its Blastfile declares. With no command,
/// blastit serves the app in production.
#[derive(Debug, Parser)]
#[command(
    name = "blastit",
    disable_help_flag = true,
    disable_help_subcommand = true,
    disable_version_flag = true
)]
pub struct Cli {
    /// Production defaults for one platform.
    #[arg(long, value_name = "NAME", value_parser = super::preset::PresetParser)]
    pub preset: Option<String>,
    // The flags every command takes, before or after the command.
    #[command(flatten)]
    pub global: Global,
    /// show this help
    #[arg(short = 'h', long)]
    pub help: bool,
    /// print the version
    #[arg(short = 'V', long)]
    pub version: bool,
    /// The command. Absent means production.
    #[command(subcommand)]
    pub command: Option<Public>,
}

/// The top-level page's examples, exit codes and "see also" (`cli-ux.md` §1.2).
pub const TOP_DOC: CommandDoc = CommandDoc {
    examples: &[],
    exit_codes: &[
        "0 done",
        "1 refused or failed",
        "2 usage or configuration error",
    ],
    see_also: &[
        "blastit help dev",
        "https://offworldnexus.github.io/blastit/",
    ],
};

/// The flags every command takes, wherever they stand on the line (`cli-ux.md` §1.1).
#[derive(Debug, Args)]
pub struct Global {
    /// auto, always or never (default auto)
    #[arg(long, value_name = "WHEN", value_enum, global = true)]
    pub color: Option<ColorArg>,
    /// only problems and results
    #[arg(short = 'q', long, global = true)]
    pub quiet: bool,
    /// also debug events
    #[arg(short = 'v', long, global = true)]
    pub verbose: bool,
}

impl Global {
    /// The log level the flags ask for: `-q` is `warn`, `-v` is `debug`, and neither
    /// asks for nothing. A line with both is refused before this is read.
    pub fn overrides(&self) -> Overrides {
        let log_level = match (self.quiet, self.verbose) {
            (true, _) => Some(Level::Warn),
            (false, true) => Some(Level::Debug),
            (false, false) => None,
        };
        Overrides { log_level }
    }
}

/// A `--color` value, with the names clap reads and suggests (`cli-ux.md` §4.4).
///
/// The choice itself is `blastit-term`'s, which knows no clap. The orphan rule keeps
/// the clap impl here, next to the flag that spells it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ColorArg(pub ColorChoice);

impl ValueEnum for ColorArg {
    fn value_variants<'a>() -> &'a [Self] {
        &[
            Self(ColorChoice::Auto),
            Self(ColorChoice::Always),
            Self(ColorChoice::Never),
        ]
    }

    fn to_possible_value(&self) -> Option<PossibleValue> {
        Some(PossibleValue::new(match self.0 {
            ColorChoice::Auto => "auto",
            ColorChoice::Always => "always",
            ColorChoice::Never => "never",
        }))
    }
}

/// The public commands, with their own flags.
#[derive(Debug, Subcommand)]
pub enum Public {
    /// run the app on this machine, no sudo, with live reload
    ///
    /// Runs the real process tree as your user: no sudo and no capabilities, and not a
    /// sandbox. Use bare `blastit` for production.
    Dev(DevArgs),
    /// prove the Blastfile matches what the app really does
    ///
    /// Runs the app's tests where the runtime has a test runner, then fails if a request
    /// reached no view, a query was not granted, or a grant or view was never used.
    #[command(visible_alias = "test")]
    Check(CheckArgs),
    /// rewrite a Blastfile in its canonical layout
    ///
    /// One directive per line, four spaces per level, one blank line between sections.
    /// Comments are kept. Without --check the rewrite is atomic and keeps the file's mode.
    Fmt(FmtArgs),
    /// language server for editors, on stdin and stdout
    ///
    /// Reads LSP messages on stdin and answers on stdout, for an editor to spawn. It takes
    /// no argument and no file, reads no BLASTIT_* variable and holds no privilege.
    Lsp(LspArgs),
    /// print shell completions for bash, zsh or fish
    ///
    /// The script is written to stdout, with no colour.
    Completions(CompletionsArgs),
    /// show the help of a command
    ///
    /// Prints the page of the command, the same page as `blastit COMMAND --help`.
    Help(HelpArgs),
}

/// `blastit completions`'s argument and its flags.
#[derive(Debug, Args)]
#[command(disable_help_flag = true)]
pub struct CompletionsArgs {
    /// the shell the script is for: bash, zsh or fish
    #[arg(value_name = "SHELL", value_enum)]
    pub shell: Option<ShellArg>,
    /// show this help
    #[arg(short = 'h', long)]
    pub help: bool,
}

/// `blastit completions`' examples, exit codes and "see also".
pub const COMPLETIONS_DOC: CommandDoc = CommandDoc {
    examples: &[
        (
            "source <(blastit completions bash)",
            "bash: add it to ~/.bashrc",
        ),
        (
            "blastit completions fish | source",
            "fish: add it to config.fish",
        ),
        (
            "blastit completions zsh > ~/.zfunc/_blastit",
            "zsh: on $fpath, before compinit",
        ),
    ],
    exit_codes: &["0 script printed", "2 missing or unknown shell"],
    see_also: &["blastit --help", "https://offworldnexus.github.io/blastit/"],
};

/// A shell `blastit completions` writes a script for. The scripts of other shells are
/// not offered, so a name outside these three is a refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ShellArg {
    /// bash: `source <(blastit completions bash)`.
    Bash,
    /// zsh: a file named `_blastit` on `$fpath`.
    Zsh,
    /// fish: `blastit completions fish | source`.
    Fish,
}

/// `blastit dev`'s flags.
#[derive(Debug, Args)]
#[command(disable_help_flag = true)]
pub struct DevArgs {
    /// port to bind, 1 to 65535 (default 8080, or PORT when set)
    #[arg(long, value_name = "N", value_parser = port_value)]
    pub port: Option<u16>,
    /// IP address to bind (default 127.0.0.1); a non-loopback address needs BLASTIT_DEV_EXPOSE=1
    #[arg(long, value_name = "ADDR", value_parser = host_value)]
    pub host: Option<IpAddr>,
    /// observe requests and SQL and propose manifest additions
    #[arg(long)]
    pub learn: bool,
    /// turn live reload off: nothing is watched
    #[arg(long)]
    pub no_reload: bool,
    /// show this help
    #[arg(short = 'h', long)]
    pub help: bool,
}

/// `blastit dev`'s examples, exit codes and "see also".
pub const DEV_DOC: CommandDoc = CommandDoc {
    examples: &[
        (
            "blastit dev",
            "run the app on this machine, with live reload",
        ),
        ("blastit dev --port 3000", "the same, on port 3000"),
    ],
    exit_codes: &[
        "0 stopped",
        "1 could not start",
        "2 usage or configuration error",
    ],
    see_also: &[
        "blastit check --help",
        "https://offworldnexus.github.io/blastit/",
    ],
};

/// `blastit check`'s flags, and the arguments after `--` that go to the tests.
#[derive(Debug, Args)]
#[command(disable_help_flag = true)]
pub struct CheckArgs {
    /// one JSON report on stdout; everything else goes to stderr
    #[arg(long)]
    pub json: bool,
    /// write what the run needed into the Blastfile
    #[arg(long)]
    pub learn: bool,
    /// with --learn: show the change and write nothing
    #[arg(long)]
    pub dry_run: bool,
    /// show this help
    #[arg(short = 'h', long)]
    pub help: bool,
    /// passed to the app's test runner (pytest for Python)
    #[arg(last = true, value_name = "TEST_ARGS")]
    pub test_args: Vec<String>,
}

/// `blastit check`'s examples, exit codes and "see also".
pub const CHECK_DOC: CommandDoc = CommandDoc {
    examples: &[
        ("blastit check", "run the tests and verify the Blastfile"),
        (
            "blastit check --json",
            "the same, as one document for CI and agents",
        ),
    ],
    exit_codes: &[
        "0 clean",
        "1 findings",
        "2 could not start",
        "3 the tests failed",
    ],
    see_also: &[
        "blastit dev --help",
        "https://offworldnexus.github.io/blastit/ci/",
    ],
};

/// `blastit fmt`'s flags and its one optional path.
#[derive(Debug, Args)]
#[command(disable_help_flag = true)]
pub struct FmtArgs {
    /// change nothing; name each file that is not canonical and exit 1
    #[arg(long)]
    pub check: bool,
    /// the file to format (default ./Blastfile, or BLASTIT_MANIFEST)
    #[arg(value_name = "PATH")]
    pub path: Option<PathBuf>,
    /// show this help
    #[arg(short = 'h', long)]
    pub help: bool,
}

/// `blastit fmt`'s examples, exit codes and "see also".
pub const FMT_DOC: CommandDoc = CommandDoc {
    examples: &[
        ("blastit fmt", "rewrite ./Blastfile in the canonical layout"),
        (
            "blastit fmt --check",
            "list the files that are not canonical, change nothing",
        ),
    ],
    exit_codes: &[
        "0 done",
        "1 not canonical (--check)",
        "2 unreadable or unparsable",
    ],
    see_also: &[
        "blastit check --help",
        "https://offworldnexus.github.io/blastit/",
    ],
};

/// `blastit lsp` takes no argument: its stdin is the protocol.
#[derive(Debug, Args)]
#[command(disable_help_flag = true)]
pub struct LspArgs {
    /// show this help
    #[arg(short = 'h', long)]
    pub help: bool,
}

/// `blastit lsp`'s examples, exit codes and "see also".
pub const LSP_DOC: CommandDoc = CommandDoc {
    examples: &[
        ("blastit lsp", "started by the editor, on stdin and stdout"),
        ("blastit lsp --help", "this page"),
    ],
    exit_codes: &["0 after shutdown", "1 the client vanished", "2 usage error"],
    see_also: &[
        "blastit dev --help",
        "https://offworldnexus.github.io/blastit/",
    ],
};

/// `blastit help [COMMAND]`.
#[derive(Debug, Args)]
#[command(disable_help_flag = true)]
pub struct HelpArgs {
    /// the command to explain: dev, check, fmt, lsp, completions or help
    #[arg(value_name = "COMMAND")]
    pub command: Option<String>,
}

/// `blastit help`'s examples, exit codes and "see also".
pub const HELP_DOC: CommandDoc = CommandDoc {
    examples: &[
        ("blastit help", "the top-level page"),
        (
            "blastit help check",
            "the same page as blastit check --help",
        ),
    ],
    exit_codes: &["0 shown", "2 no such command"],
    see_also: &["blastit --help"],
};

/// A `--port` value: a whole number from 1 to 65535, with the spaces around it
/// that an environment file or a CI variable may carry.
///
/// # Errors
///
/// A sentence naming the value, which is what the refusal says.
pub fn port_value(value: &str) -> Result<u16, String> {
    let message = || format!("`--port` wants a whole number from 1 to 65535, not `{value}`");
    let port: u16 = value.trim().parse().map_err(|_| message())?;
    if port == 0 {
        return Err(message());
    }
    Ok(port)
}

/// A `--host` value: an IP address, not a host name (`R2`).
///
/// # Errors
///
/// A sentence naming the value.
pub fn host_value(value: &str) -> Result<IpAddr, String> {
    value
        .trim()
        .parse()
        .map_err(|_| format!("`--host` wants an IP address such as 127.0.0.1, not `{value}`"))
}
