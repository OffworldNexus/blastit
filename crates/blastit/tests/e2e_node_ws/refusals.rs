#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Upgrade refusals through the real `blastit dev` (TESTING_PLAN.md "Undeclared
//! websocket refused": an upgrade the route cannot take is refused with its status
//! code on the wire. The `403` carries no body, so the reason is in the boot's log.)
//!
//! * A Node module with no `upgrade` export answers `403` (ADR-0018 point 8): the
//!   facade refuses the handshake and the boot logs the reason. Every Node under
//!   test is run.
//! * `blastit dev --learn` takes an upgrade to a declared Node route (`101`) and
//!   refuses an unrouted one `404`, learning nothing from it.
//! * A WSGI view answers `501`, and a PHP view answers `501`: neither runtime has
//!   websockets, so the scheduler refuses the upgrade before any view takes it.
//!
//! Each refusal leaves the view serving. A host without CPython 3.14 (set
//! `BLASTIT_TEST_PYTHON_314`, or `uv python install 3.14`) prints a `SKIP` line and
//! passes that leg, as `e2e_body_framing.rs` does. A host without the NTS `libphp` and
//! shim fails the PHP leg, naming `make php-sapi`, as the other PHP legs do.
//!
//! The legs are gated by the runtime they test: the node legs need `feature = "node"`,
//! the WSGI leg `feature = "python"`, the PHP leg `feature = "php"`, and each compiles
//! only the helpers it uses, so every feature set builds this file warning-free.

use crate::node_boot::Boot;
#[cfg(any(feature = "python", feature = "php"))]
use crate::node_boot::plain_project;
#[cfg(feature = "node")]
use crate::node_boot::{BootSpec, for_each_node, nodes_under_test, prepared_app};
#[cfg(feature = "node")]
use crate::ws_wire::{open_accepted, upgrade};
#[cfg(feature = "node")]
use std::fs;
#[cfg(feature = "python")]
use std::path::PathBuf;
#[cfg(feature = "python")]
use std::process::{Command, Stdio};
#[cfg(feature = "node")]
use std::time::Duration;

/// The RFC 6455 worked key: any valid 16-byte key will do for a refusal.
#[cfg(any(feature = "python", feature = "php"))]
const KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";

/// A Node entry with no `upgrade` export: a websocket to it is refused `403`.
#[cfg(feature = "node")]
const PLAIN_BLASTFILE: &str =
    "app \"plain\"\n\nentrypoint node \"plain.mjs\"\n\nview site \"/*\" {}\n";

#[cfg(feature = "node")]
#[test]
fn a_node_module_without_an_upgrade_export_refuses_the_websocket_with_403() {
    for_each_node(
        "node-ws",
        "no-upgrade",
        PLAIN_BLASTFILE,
        &[],
        |boot, node| {
            let line = node.version.as_str();
            let (answer, socket) = upgrade(boot.port, "/", &[]).unwrap();
            assert!(
                socket.is_none(),
                "{line}: a refused upgrade opens no socket"
            );
            assert_eq!(
                answer.status, 403,
                "{line}: no upgrade export is 403:\n{}",
                answer.head
            );
            boot.await_log(
                "so this websocket is refused with 403",
                Duration::from_secs(30),
                line,
            );
            assert_eq!(
                boot.get("/").body,
                "plain",
                "{line}: the view keeps serving"
            );
        },
    );
}

/// The `--learn` entry: a declared route at `/chat/*`, and nothing else.
#[cfg(feature = "node")]
const LEARN_BLASTFILE: &str =
    "app \"learn\"\n\nentrypoint node \"ws-echo.mjs\"\n\nview site \"/chat/*\" {}\n";

/// `blastit dev --learn` (TESTING_PLAN.md "Undeclared websocket refused"): an upgrade
/// to a declared Node route is accepted and echoes, and an upgrade that matches no
/// route is refused `404`. The `--learn` fallback never takes an upgrade
/// (`request_begin.rs`), and the learn pass ignores refused requests
/// (`dev_learn/learn.rs`), so the unrouted refusal learns nothing: the Blastfile is
/// byte-identical after it.
#[cfg(feature = "node")]
#[test]
fn dev_learn_accepts_a_declared_node_upgrade_and_refuses_an_unrouted_one_with_404() {
    let nodes = nodes_under_test();
    let project = prepared_app("node-ws", "learn-upgrade", &nodes[0], LEARN_BLASTFILE, &[]);
    let blastfile = fs::read_to_string(project.join("Blastfile")).expect("the Blastfile");
    // The boot's readiness is a declared route, so `--learn` never learns on boot.
    let spec = BootSpec {
        tag: "learn-upgrade",
        env: &[],
        args: &["--learn"],
        ready: "/chat/ready",
    };
    Boot::on_each_node(
        &nodes,
        &project,
        &spec,
        |_| {},
        |boot, node| {
            let line = node.version.as_str();

            let mut socket = open_accepted(boot.port, "/chat/room", &[])
                .unwrap_or_else(|err| panic!("{line}: a declared route takes the upgrade: {err}"));
            socket.send_text("learn").unwrap();
            assert_eq!(
                socket.next().unwrap(),
                crate::ws_wire::Msg::Text("learn".into()),
                "{line}: the declared route echoes"
            );

            let (answer, none) = upgrade(boot.port, "/nowhere", &[]).unwrap();
            assert_eq!(
                answer.status, 404,
                "{line}: an unrouted upgrade:\n{}",
                answer.head
            );
            assert!(none.is_none(), "{line}: a refused upgrade opens no socket");
            assert_eq!(
                fs::read_to_string(project.join("Blastfile")).expect("the Blastfile"),
                blastfile,
                "{line}: the unrouted upgrade learned nothing"
            );
        },
    );
}

/// The CPython 3.14 a WSGI leg boots with, or `None` (the leg then skips).
#[cfg(feature = "python")]
fn python_314() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("BLASTIT_TEST_PYTHON_314") {
        return Some(PathBuf::from(path));
    }
    let output = Command::new("uv")
        .args(["python", "find", "--no-project", "3.14"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let path = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim().to_owned());
    path.is_file().then_some(path)
}

/// The upgrade headers a browser sends, which the refusal must see whole: a valid
/// handshake that the route cannot take.
#[cfg(any(feature = "python", feature = "php"))]
fn upgrade_status(port: u16) -> u16 {
    let headers = [
        ("Upgrade", "websocket"),
        ("Connection", "Upgrade"),
        ("Sec-WebSocket-Key", KEY),
        ("Sec-WebSocket-Version", "13"),
    ];
    crate::views::request_with(port, "GET", "/", &headers, None)
        .expect("the boot answers the upgrade")
        .status
}

#[cfg(feature = "python")]
const WSGI_BLASTFILE: &str = "app \"wsgi\"\nentrypoint python \"app:app\"\n\nview site \"/*\" {}\n";

#[cfg(feature = "python")]
const WSGI_APP: &str = r#"def app(environ, start_response):
    start_response("200 OK", [("Content-Type", "text/plain")])
    return [b"wsgi"]
"#;

#[cfg(feature = "python")]
#[test]
fn a_wsgi_view_answers_an_upgrade_501() {
    let Some(python) = python_314() else {
        eprintln!(
            "SKIP a_wsgi_view_answers_an_upgrade_501: no CPython 3.14 (uv python install 3.14, \
             or set BLASTIT_TEST_PYTHON_314)"
        );
        return;
    };
    let project = plain_project("wsgi-upgrade", WSGI_BLASTFILE, &[("app.py", WSGI_APP)]);
    let boot = Boot::start(
        &project,
        "wsgi-upgrade",
        &[("BLASTIT_PYTHON", python.display().to_string())],
    );
    assert_eq!(
        upgrade_status(boot.port),
        501,
        "a WSGI view has no websockets"
    );
    assert_eq!(boot.get("/").body, "wsgi", "the view keeps serving");
}

#[cfg(feature = "php")]
const PHP_BLASTFILE: &str = "entrypoint php \"public/index.php\"\n\nview site \"/*\" {}\n";

/// The PHP leg needs the host's NTS `libphp` and shim, and fails without them, naming
/// `make php-sapi`, as the other PHP legs do (`Makefile`, `rs-test`).
#[cfg(feature = "php")]
#[test]
fn a_php_view_answers_an_upgrade_501() {
    let host = crate::php_host::require_host_php("a_php_view_answers_an_upgrade_501");
    let project = plain_project(
        "php-upgrade",
        PHP_BLASTFILE,
        &[("public/index.php", "<?php echo 'php';\n")],
    );
    let boot = Boot::start(&project, "php-upgrade", &[]);
    assert_eq!(
        upgrade_status(boot.port),
        501,
        "a PHP view (libphp {}, shim {}) has no websockets",
        host.libphp.display(),
        host.shim.display()
    );
    assert_eq!(boot.get("/").body, "php", "the view keeps serving");
}
