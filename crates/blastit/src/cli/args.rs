//! The public command line (`cli-ux.md` §4.4): `blastit [--preset NAME] [COMMAND] [ARGS]`.
//!
//! This is the only grammar a person types, and it has no field for an internal
//! flag (`--stage`, `--role`, the descriptors): those belong to
//! [`super::reexec::Reexec`], so suggestions and completions never see them.
//! Values are checked where clap reads them; the rules that span arguments are
//! checked in [`super::route`].

use std::net::IpAddr;
use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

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
    #[arg(long, value_name = "NAME", value_parser = super::preset::value)]
    pub preset: Option<String>,
    /// `-h`, `--help`: the help of the command it is with.
    #[arg(short = 'h', long)]
    pub help: bool,
    /// `-V`, `--version`: the version, and nothing else on the line.
    #[arg(short = 'V', long)]
    pub version: bool,
    /// The command. Absent means production.
    #[command(subcommand)]
    pub command: Option<Public>,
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
    /// Print the help of a command.
    Help(HelpArgs),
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
