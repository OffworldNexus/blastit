//! The command line: which role to play, and in which installation (§2.1, §4).
//!
//! One program plays every role (§2), and the role is chosen by argv:
//!
//! ```text
//! blastit                                     stage 0: root, real environment
//! blastit --stage=1 --config-fd=N …           stage 1: root, app environment
//! blastit --role=dbproxy --secrets-fd=N …     dbproxy: uid B+3, empty environment
//! ```
//!
//! The public grammar is `args::Cli` (clap parses it, and nothing else writes the
//! usage); the internal grammar is `reexec::Reexec`, which only the process tree
//! writes. `route` decides which one a line is, and every refusal is one
//! [`blastit_term`] value written through [`Out`]. Nothing here reads the
//! environment or a file on the command line's behalf: the one read of the
//! environment is the root's snapshot (`environment::Snapshot`).
//!
//! # The modules
//!
//! * `args` — the public grammar, and the value parsers of its flags.
//! * `reexec` — the internal grammar, and its cross-argument rules.
//! * `route` — which grammar a line belongs to, and what it answers.
//! * `refuse` — a clap error, or a refused rule, as one `Refusal`.
//! * `environment` — `PORT` and `BLASTIT_PRESET`, read at the root.
//! * `handoff` — §4: hand `dev`/`check`/`fmt`/`lsp` to the project's own `blastit`.
//! * `help` — the help pages. `preset` — the preset names on the line.
//! * `completions` — the shell completion scripts, from the public grammar only.
//! * `run` — where a validated command line is handed to the stage that runs it.
//!
//! # Library and binary
//!
//! This module is the whole binary. `crates/blastit`'s `main` calls it with a
//! [`Host`] that re-executes `/proc/self/exe` (§4), and a wheel's console script
//! `exec`s that same binary (`blastit/_bin/blastit`), so there is one shape of
//! every role and no interpreter hosts a stage.

use std::ffi::OsString;
use std::net::IpAddr;
use std::path::PathBuf;

use blastit_term::blocks::{Refusal, plain};
use blastit_term::out::{Out, Product, Sink};

use crate::config::Overrides;
use crate::host::Host;
use crate::logs::Colour;
use crate::stage0;
use crate::stage1;
use crate::term;

use args::{Cli, DevArgs, Public};
use environment::{Handoff, Snapshot};
use reexec::Reexec;
use route::{Route, USAGE_EXIT};
use run::{run_check, run_dev, run_fmt};

mod args;
pub(crate) mod busy;
mod completions;
mod environment;
mod exec;
mod handoff;
mod help;
mod preset;
mod reexec;
mod refuse;
mod route;
mod run;

#[cfg(test)]
mod tests;

/// The commands a line can hand to the project's own `blastit` (§4).
///
/// A subcommand is the first word, so `test` is `Check`. Production has no
/// command of its own: a deployment is the artifact the operator installed (`R6`–`R8`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    /// `blastit dev`: the unprivileged single-UID simulation (`R2`).
    Dev,
    /// `blastit check` and its exact alias `blastit test` (`R3`).
    Check,
    /// `blastit fmt`: rewrite a `Blastfile` in the canonical layout (`R19`).
    Fmt,
    /// `blastit lsp`: speak LSP on stdin/stdout for an editor.
    Lsp,
}

/// `blastit dev`'s accepted arguments, validated (`R2`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevOptions {
    /// `--port`, or `PORT`, or `8080`; always `1..=65535`.
    pub port: u16,
    /// `--host`, or `127.0.0.1`.
    pub host: IpAddr,
    /// `--learn`: observe statements instead of refusing them.
    pub learn: bool,
    /// `--no-reload`: turn live reload off — nothing is watched, and neither
    /// reload event is printed (`docs/reference/cli.md` `## blastit dev`).
    pub no_reload: bool,
    /// The random source the runtime root's name is read from: `/dev/urandom`.
    /// It is not an argument: the refusal of an unreadable source is tested in
    /// `dev_learn/root.rs`, which passes one by constructor.
    pub random_source: PathBuf,
}

/// `blastit check`'s accepted arguments, validated (`R3`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckOptions {
    /// `--json`: at most one JSON document on stdout.
    pub json: bool,
    /// `--learn`: propose routes and queries from the run.
    pub learn: bool,
    /// `--dry-run`, only with `--learn`.
    pub dry_run: bool,
    /// Everything after `--`, passed to `pytest -q` verbatim.
    pub pytest_args: Vec<String>,
}

/// `blastit fmt`'s accepted arguments, validated (`R19`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FmtOptions {
    /// `--check`: change nothing, and report a file that is not canonical.
    pub check: bool,
    /// The file to format; `None` means the discovered default (`./Blastfile`
    /// unless the manifest variable names another).
    pub path: Option<PathBuf>,
}

/// Runs the role the command line names, in the installation `host` describes.
///
/// Returns the process exit status. Stage 0 and stage 1 never return at all.
pub fn main(host: Host, argv: Vec<OsString>) -> u8 {
    // The composition root reads the presentation facts once (R19), then decides the
    // streams once the line's `--color` is known; nothing below asks again.
    let presentation = term::read();
    let streams = term::streams(&presentation, route::colour_choice(&argv));
    let colour = term::colour(&streams);
    // One snapshot of the process environment, read here and nowhere else: the
    // handoff answers from it, and an `execve` replacement is started with it.
    let handoff = environment::Handoff::read(environment::Snapshot::read());
    let route = route::route(&argv);
    let product = match &route {
        Route::Public(cli) if json_check(cli) => Product::Json,
        _ => Product::Human,
    };
    let out = Out::new(
        Sink::Stdout,
        Sink::Stderr,
        streams.stdout,
        streams.stderr,
        product,
    );
    match route {
        Route::Print(text) => {
            if let Some(human) = out.human() {
                out.stdout(&human, &text);
            }
            SUCCESS
        }
        Route::Help(topic) => {
            if let Some(human) = out.human() {
                out.stdout(&human, &help::page(topic).render(out.stdout_caps()));
            }
            SUCCESS
        }
        Route::Refuse { refusal, exit } => refuse(&out, refusal, exit),
        Route::Public(cli) => public(cli, &argv, &host, colour, &out, &handoff),
        Route::Internal(args) => internal(args, &host, colour, &out, &handoff.environment),
    }
}

/// A public command line that was parsed and validated.
fn public(
    cli: Cli,
    argv: &[OsString],
    host: &Host,
    colour: Colour,
    out: &Out,
    handoff: &Handoff,
) -> u8 {
    // `-q`/`-v` are read here, once, and handed down: nothing below reads the flags again.
    let overrides = cli.global.overrides();
    let preset = cli.preset;
    match cli.command {
        None => {
            if let Some(refusal) =
                environment::preset_refusal(preset.as_deref(), &handoff.environment)
            {
                return refuse(out, refusal, USAGE_EXIT);
            }
            stage0::run(host, preset.as_deref(), colour, overrides)
        }
        Some(Public::Dev(args)) => match dev_options(&args, &handoff.environment) {
            Ok(options) => after_handoff(Command::Dev, argv, handoff, || {
                run_dev(host, &options, colour, overrides)
            }),
            Err(refusal) => refuse(out, refusal, USAGE_EXIT),
        },
        Some(Public::Check(args)) => {
            let options = CheckOptions {
                json: args.json,
                learn: args.learn,
                dry_run: args.dry_run,
                pytest_args: args.test_args,
            };
            after_handoff(Command::Check, argv, handoff, || {
                run_check(host, &options, colour, overrides)
            })
        }
        Some(Public::Fmt(args)) => {
            let options = FmtOptions {
                check: args.check,
                path: args.path,
            };
            after_handoff(Command::Fmt, argv, handoff, || run_fmt(&options))
        }
        Some(Public::Lsp(_)) => after_handoff(Command::Lsp, argv, handoff, run_lsp),
        // The route answers `help` and `completions` itself, so no parsed line reaches this arm.
        Some(Public::Help(_) | Public::Completions(_)) => SUCCESS,
    }
}

/// The `dev` options of a parsed line: `PORT` fills in a missing `--port`.
fn dev_options(args: &DevArgs, snapshot: &Snapshot) -> Result<DevOptions, Refusal> {
    let port = match args.port {
        Some(port) => port,
        None => environment::dev_port(snapshot)?,
    };
    Ok(DevOptions {
        port,
        host: args.host.unwrap_or(IpAddr::from([127, 0, 0, 1])),
        learn: args.learn,
        no_reload: args.no_reload,
        random_source: PathBuf::from(crate::dev_learn::RANDOM_SOURCE),
    })
}

/// An internal command line: the image the process tree started.
fn internal(args: Reexec, host: &Host, colour: Colour, out: &Out, snapshot: &Snapshot) -> u8 {
    if let Some(refusal) = environment::preset_refusal(None, snapshot) {
        return refuse(out, refusal, USAGE_EXIT);
    }
    dispatch(args, host, colour, out)
}

/// Writes one refusal to stderr, and returns its exit status.
fn refuse(out: &Out, refusal: Refusal, exit: u8) -> u8 {
    out.stderr(&refusal.render(out.stderr_caps()));
    exit
}

/// Writes one internal refusal: one sentence and no fix. The internal grammar never
/// names its own flags as a fix (`cli-ux.md` §4.4), so there is nothing else to say.
fn internal_refusal(out: &Out, what: &str) -> u8 {
    refuse(out, plain(what, None, None), FAILURE)
}

/// Whether the line is `blastit check --json`, which owns stdout for its document.
fn json_check(cli: &Cli) -> bool {
    matches!(&cli.command, Some(Public::Check(args)) if args.json)
}

/// §4: let the project's own `blastit` answer `command`, or run `this` image.
///
/// A valid handoff replaces this process image and never returns, and a refusal has
/// already been printed, so `Some` is the status to exit with.
fn after_handoff(
    command: Command,
    argv: &[OsString],
    handoff: &Handoff,
    this: impl FnOnce() -> u8,
) -> u8 {
    match handoff::attempt(command, argv, handoff) {
        Some(status) => status,
        None => this(),
    }
}

/// The exit status of everything that refuses to start (§4).
const FAILURE: u8 = 1;

/// The exit status of `--help`, which is not a failure.
const SUCCESS: u8 = 0;

/// `blastit fmt`'s "could not read, parse or write" failure (`R19`).
const FMT_FAILURE: u8 = 2;

/// `blastit fmt --check`'s "this file is not in canonical layout" (`R19`).
const FMT_NOT_CANONICAL: u8 = 1;

/// The `blastit lsp` session.
///
/// The capability check comes **first**, before a byte of the editor's input is
/// read: a binary carrying `CAP_*` would grant them to this process image, and a
/// `Blastfile` is policy, not input, so an editor's text tool holds nothing.
/// `hold_none` is the check, not the drop — a plain install has nothing to drop.
///
/// It stays in this file on purpose: the capability check must precede the session,
/// and keeping both here makes that order easy to read in one place.
///
/// # Returns
///
/// [`crate::lsp::run`]'s exit status: `0` only after the client said `shutdown`,
/// `1` when it disappeared without one.
fn run_lsp() -> u8 {
    if blastit_sys::caps::hold_none().is_err() {
        // The error's own words name capabilities of the process, never a document.
        // It goes to stderr, because stdout is the protocol.
        eprintln!("blastit lsp: internal error");
        return FAILURE;
    }
    crate::lsp::run()
}

/// Runs the role the internal arguments name.
fn dispatch(args: Reexec, host: &Host, colour: Colour, out: &Out) -> u8 {
    if let Some(role) = args.role.as_deref() {
        return match role {
            "dbproxy" => {
                let (Some(secrets_fd), Some(events_fd), Some(ready_fd)) =
                    (args.secrets_fd, args.events_fd, args.ready_fd)
                else {
                    return internal_refusal(
                        out,
                        "the database proxy is started by blastit, and was started without its pipes",
                    );
                };
                // D6: this process is this file `execve`d again, and a binary
                // with file capabilities is granted them *by the execve*. dbproxy
                // holds the real credentials (§2.2): it may not hold a capability.
                // `hold_none` is the check, not the drop.
                if let Err(err) = blastit_sys::caps::hold_none() {
                    return internal_refusal(
                        out,
                        &format!("the database proxy could not drop its capabilities: {err}"),
                    );
                }
                // Absent means on: `BLASTIT_SECCOMP` defaults to on (§8.2).
                let seccomp = args.seccomp.unwrap_or(true);
                let code = crate::roles::dbproxy(secrets_fd, events_fd, ready_fd, seccomp);
                u8::try_from(code).unwrap_or(FAILURE)
            }
            // The reload's load probe (#513): a hidden role, never in `--help`.
            #[cfg(feature = "python")]
            "load-probe" => {
                let (Some(config_fd), Some(lib), Some(shim)) =
                    (args.config_fd, args.py_lib_fd, args.py_shim_fd)
                else {
                    return internal_refusal(
                        out,
                        "the load probe is started by blastit, and was started without its descriptors",
                    );
                };
                stage1::run_load_probe(config_fd, lib, shim, out)
            }
            other => internal_refusal(out, &format!("there is no role `{other}`")),
        };
    }

    match args.stage {
        None | Some(0) => stage0::run(host, None, colour, Overrides::default()),
        Some(1) => {
            let Some(config_fd) = args.config_fd else {
                return internal_refusal(
                    out,
                    "this stage is started by blastit, and was started without its configuration",
                );
            };
            stage1::run(
                stage1::Options {
                    config_fd,
                    dbproxy_pid: args.dbproxy_pid,
                    dbproxy_events_fd: args.dbproxy_events_fd,
                    dbproxy_stdout_fd: args.dbproxy_stdout_fd,
                    dbproxy_stderr_fd: args.dbproxy_stderr_fd,
                    dev_root: args.dev_root,
                    dev_host: args.dev_host,
                    dev_obs_fd: args.dev_obs_fd,
                    dev_ctl_fd: args.dev_ctl_fd,
                    dev_reload: args.dev_reload.unwrap_or(true),
                    dev_adopt_fd: args.dev_adopt_fd,
                    dev_manifest_fd: args.dev_manifest_fd,
                    dev_policy_fd: args.dev_policy_fd,
                    dev_reload_since: args.dev_reload_since,
                    #[cfg(feature = "python")]
                    py_lib_fd: args.py_lib_fd,
                    #[cfg(feature = "python")]
                    py_shim_fd: args.py_shim_fd,
                },
                colour,
            )
        }
        Some(other) => internal_refusal(out, &format!("there is no stage `{other}`")),
    }
}
