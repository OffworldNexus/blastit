//! Critical: what a Node boot's refusal may say of the application's own error
//! (`ADR-0018` point 5, `#398`, `#645`).
//!
//! Real `node`, real addon, real bootstrap and the real boot probe (`await_ready`)
//! over a view forked by the real child sequence. The two surfaces differ in one
//! thing only: under `Surface::Dev` a failed entry import is named (its class, its
//! file and line, and the first line of its message); under `Surface::Production`
//! the refusal carries no text the application wrote. The production half is the
//! split the owner ruled, and it is asserted on the same entries the dev half names.
//!
//! The `blastit view: ` prefix is not authenticated (`#398`): a production entry
//! that writes the prefix itself is quoted by the probe, and the case below pins
//! that as today's behaviour until `#398` lands.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use blastit_frame::Limits;
use blastit_sys::child::{Filter, Privileges};
use blastit_sys::{PROBE_TIMEOUT_DEFAULT, Rlimits, SeccompRole, current_signal_mask, fork};
use blastit_view::spawn::{ForkProtocol, SpawnContext};
use blastit_view_node::{NodeViewSpawn, Surface, await_ready, fork_node_probe};

mod common;
use common::{Case, Host};

/// The clock limit the probe waits under: the boot's own default, so the suite adds no number.
const WITHIN: Duration = PROBE_TIMEOUT_DEFAULT;

/// A top-level throw of a message that carries a secret, on line 1.
const THROWS: &str = "throw new Error('hunter2 secret');\n\
                      export const handler = (req, res) => res.end('ok');\n";

/// A parse error on line 2.
const SYNTAX: &str = "export const ok = 1;\n\
                      export function (((\n";

/// Writes the prefix the probe quotes, then exits before `READY`.
const PREFIXED: &str = "process.stderr.write('blastit view: hunter2\\n');\n\
                        process.exit(3);\n";

const VALID: &str = "export const handler = (req, res) => res.end('ok');\n";

/// The boot probe of `source` as a Node entry under `surface`: `Ok` when the view
/// reaches `READY`, else the refusal the probe returns.
fn probe(host: &Host, name: &str, source: &str, surface: Surface) -> Result<(), String> {
    let dir = common::scratch(name)?;
    let entry = dir.join("handler.mjs");
    common::write_file(&entry, source)?;
    fs::set_permissions(&entry, fs::Permissions::from_mode(0o644))
        .map_err(|err| format!("chmod {}: {err}", entry.display()))?;
    let runtime = common::prepare(host, &entry)?.with_surface(surface);
    let ctx = SpawnContext {
        route: "app".to_owned(),
        uid: rustix::process::getuid().as_raw(),
        frame_limits: Limits::default(),
        rlimits: Rlimits {
            nofile: Some(1024),
            ..Rlimits::default()
        },
        privileges: Privileges::Shared,
        filter: Filter::Seccomp(SeccompRole::View { egress: false }),
        egress: false,
        mask: current_signal_mask().map_err(|err| err.to_string())?,
    };
    let forker = |_: ForkProtocol| fork();
    let forked = fork_node_probe(
        NodeViewSpawn {
            ctx,
            runtime: &runtime,
            working_dir: dir.clone(),
            env: common::swapped_env(),
            protocol: ForkProtocol::NoInterpreter,
            mode: runtime.mode(),
            report: None,
            before_exec: None,
        },
        &forker,
    )
    .map_err(|err| format!("fork the probe: {err}"))?;
    // The composition root maps the refusal the same way (`NodeBoot::probe`).
    await_ready(forked, "app", WITHIN).map_err(|reason| {
        runtime.locate_syntax_error(reason, &dir, WITHIN, &forker, ForkProtocol::NoInterpreter)
    })
}

/// The refusal of a probe that must refuse: its reason, or an error when it reached `READY`.
fn refusal(result: Result<(), String>) -> Result<String, String> {
    match result {
        Ok(()) => Err("the entry reached READY, so there was no refusal".to_owned()),
        Err(reason) => Ok(reason),
    }
}

fn ensure(holds: bool, reason: String) -> Result<(), String> {
    if holds { Ok(()) } else { Err(reason) }
}

/// Production: the throw is refused with the sentence that has always been there, and
/// the message of the error, which carries the secret, is nowhere in it.
fn production_refusal_names_no_application_text(host: &Host) -> Result<(), String> {
    let reason = refusal(probe(host, "prod-throws", THROWS, Surface::Production))?;
    ensure(
        reason.contains("its own error is not copied here"),
        format!("production keeps today's sentence: {reason}"),
    )?;
    ensure(
        !reason.contains("hunter2"),
        format!("the production refusal carries the application's text: {reason}"),
    )
}

/// Dev: the same throw names its class, its file and line, and the first line of its message.
fn dev_refusal_names_the_error(host: &Host) -> Result<(), String> {
    let reason = refusal(probe(host, "dev-throws", THROWS, Surface::Dev))?;
    ensure(
        reason.contains("Error: hunter2 secret (handler.mjs:1)"),
        format!("the dev refusal names the class, the message and the line: {reason}"),
    )
}

/// Dev: a syntax error names its class, its message and the line `node --check` reports.
fn dev_syntax_refusal_names_the_line(host: &Host) -> Result<(), String> {
    let reason = refusal(probe(host, "dev-syntax", SYNTAX, Surface::Dev))?;
    ensure(
        reason.contains(
            "the entry did not load: SyntaxError: Function statements require a function name (handler.mjs:2)",
        ),
        format!("the dev refusal names the class, the message and the line: {reason}"),
    )
}

/// Production: the same syntax error gets today's sentence, with no line and no text of
/// the application's error, because no check runs outside `blastit dev`.
fn production_syntax_refusal_has_no_line_or_text(host: &Host) -> Result<(), String> {
    let reason = refusal(probe(host, "prod-syntax", SYNTAX, Surface::Production))?;
    ensure(
        reason.contains("its own error is not copied here")
            && !reason.contains("handler.mjs:2")
            && !reason.contains("SyntaxError"),
        format!("production names no line and no application error: {reason}"),
    )
}

/// Production quotes a `blastit view: ` line the entry itself wrote. That is the
/// unauthenticated prefix of `#398`, which is still open: this pins today's behaviour,
/// and it flips when the bootstrap's line is authenticated.
fn production_quotes_the_prefix_until_398_lands(host: &Host) -> Result<(), String> {
    let reason = refusal(probe(host, "prod-prefixed", PREFIXED, Surface::Production))?;
    ensure(
        reason.contains("hunter2"),
        format!("the probe quotes the prefixed line today (#398 open): {reason}"),
    )
}

/// A valid entry reaches `READY` under both surfaces: the surface changes what a
/// refusal says, never whether a healthy entry boots.
fn a_valid_entry_reaches_ready(host: &Host) -> Result<(), String> {
    probe(host, "valid-dev", VALID, Surface::Dev)
        .map_err(|reason| format!("a valid entry under dev refused: {reason}"))?;
    probe(host, "valid-prod", VALID, Surface::Production)
        .map_err(|reason| format!("a valid entry in production refused: {reason}"))
}

const CASES: &[(&str, Case)] = &[
    (
        "production refusal names no application text",
        production_refusal_names_no_application_text,
    ),
    (
        "dev refusal names the error, its class, file and line",
        dev_refusal_names_the_error,
    ),
    (
        "dev syntax refusal names the class, the message and the line",
        dev_syntax_refusal_names_the_line,
    ),
    (
        "production syntax refusal names no line and no application text",
        production_syntax_refusal_has_no_line_or_text,
    ),
    (
        "production quotes the unauthenticated prefix until #398 lands",
        production_quotes_the_prefix_until_398_lands,
    ),
    (
        "a valid entry reaches READY under both surfaces",
        a_valid_entry_reaches_ready,
    ),
];

fn main() {
    match common::host() {
        Ok(host) => common::run(CASES, &host),
        Err(reason) => {
            println!("FAIL host: {reason}");
            std::process::exit(1);
        }
    }
}
