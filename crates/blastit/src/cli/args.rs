//! The public command line (`cli-ux.md` §4.4): `blastit [--preset NAME] [COMMAND] [ARGS]`.
//!
//! This is the only grammar a person types, and it has no field for an internal
//! flag (`--stage`, `--role`, the descriptors): those belong to
//! [`super::reexec::Reexec`], so suggestions and completions never see them.
//! Values are checked where clap reads them; the rules that span arguments are
//! checked in [`super::route`].

use std::net::IpAddr;
use std::path::PathBuf;

use blastit_events::Level;
use blastit_term::caps::ColorChoice;
use clap::builder::PossibleValue;
use clap::{Args, Parser, Subcommand, ValueEnum};

use crate::config::Overrides;

/// `blastit`'s public arguments. Without a command it is production.
#[derive(Debug, Parser)]
#[command(
    name = "blastit",
    disable_help_flag = true,
    disable_help_subcommand = true,
    disable_version_flag = true
)]
pub struct Cli {
    /// `--preset NAME`: the production defaults for one platform.
    #[arg(long, value_name = "NAME", value_parser = super::preset::PresetParser)]
    pub preset: Option<String>,
    /// `-h`, `--help`: the help of the command it is with.
    #[arg(short = 'h', long)]
    pub help: bool,
    /// `-V`, `--version`: the version, and nothing else on the line.
    #[arg(short = 'V', long)]
    pub version: bool,
    /// The flags every command takes, before or after the command.
    #[command(flatten)]
    pub global: Global,
    /// The command. Absent means production.
    #[command(subcommand)]
    pub command: Option<Public>,
}

/// The flags every command takes, wherever they stand on the line (`cli-ux.md` §1.1).
#[derive(Debug, Args)]
pub struct Global {
    /// Colour: auto, always or never (default auto).
    #[arg(long, value_name = "WHEN", value_enum, global = true)]
    pub color: Option<ColorArg>,
    /// `-q`, `--quiet`: only problems and results.
    #[arg(short = 'q', long, global = true)]
    pub quiet: bool,
    /// `-v`, `--verbose`: also debug events.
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
    /// Run the app on this machine, with live reload and no sudo.
    Dev(DevArgs),
    /// Prove the Blastfile matches what the app really does (CI).
    #[command(alias = "test")]
    Check(CheckArgs),
    /// Rewrite a Blastfile in its canonical layout.
    Fmt(FmtArgs),
    /// The language server, on stdin and stdout.
    Lsp(LspArgs),
    /// Print a shell completion script (bash, zsh, fish).
    Completions(CompletionsArgs),
    /// Print the help of a command.
    Help(HelpArgs),
}

/// `blastit completions`'s argument and its flags.
#[derive(Debug, Args)]
#[command(disable_help_flag = true)]
pub struct CompletionsArgs {
    /// The shell the script is for: bash, zsh or fish.
    #[arg(value_name = "SHELL", value_enum)]
    pub shell: Option<ShellArg>,
    /// `-h`, `--help`.
    #[arg(short = 'h', long)]
    pub help: bool,
}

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
    /// `--port N`: the port to bind, `1..=65535`; `PORT` or `8080` otherwise.
    #[arg(long, value_name = "N", value_parser = port_value)]
    pub port: Option<u16>,
    /// `--host ADDR`: the IP address to bind; `127.0.0.1` otherwise.
    #[arg(long, value_name = "ADDR", value_parser = host_value)]
    pub host: Option<IpAddr>,
    /// `--learn`: observe requests and SQL and propose manifest additions.
    #[arg(long)]
    pub learn: bool,
    /// `--no-reload`: live reload off, nothing watched.
    #[arg(long)]
    pub no_reload: bool,
    /// `-h`, `--help`.
    #[arg(short = 'h', long)]
    pub help: bool,
}

/// `blastit check`'s flags, and the arguments after `--` that go to the tests.
#[derive(Debug, Args)]
#[command(disable_help_flag = true)]
pub struct CheckArgs {
    /// `--json`: one JSON document on stdout.
    #[arg(long)]
    pub json: bool,
    /// `--learn`: propose routes and queries from the run.
    #[arg(long)]
    pub learn: bool,
    /// `--dry-run`: with `--learn`, show the proposal and write nothing.
    #[arg(long)]
    pub dry_run: bool,
    /// `-h`, `--help`.
    #[arg(short = 'h', long)]
    pub help: bool,
    /// Everything after `--`, passed to the app's test runner verbatim.
    #[arg(last = true, value_name = "TEST_ARGS")]
    pub test_args: Vec<String>,
}

/// `blastit fmt`'s flags and its one optional path.
#[derive(Debug, Args)]
#[command(disable_help_flag = true)]
pub struct FmtArgs {
    /// `--check`: change nothing, and report a file that is not canonical.
    #[arg(long)]
    pub check: bool,
    /// The file to format; `./Blastfile` (or `BLASTIT_MANIFEST`) when absent.
    #[arg(value_name = "PATH")]
    pub path: Option<PathBuf>,
    /// `-h`, `--help`.
    #[arg(short = 'h', long)]
    pub help: bool,
}

/// `blastit lsp` takes no argument: its stdin is the protocol.
#[derive(Debug, Args)]
#[command(disable_help_flag = true)]
pub struct LspArgs {
    /// `-h`, `--help`.
    #[arg(short = 'h', long)]
    pub help: bool,
}

/// `blastit help [COMMAND]`.
#[derive(Debug, Args)]
#[command(disable_help_flag = true)]
pub struct HelpArgs {
    /// The command to explain: `dev`, `check`, `fmt` or `lsp`.
    #[arg(value_name = "COMMAND")]
    pub command: Option<String>,
}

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
