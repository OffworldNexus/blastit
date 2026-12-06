#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Port races of the Node legs' boot (`common/node_boot.rs`), per `common/ports.rs`'s
//! "every serving boot retries": a `blastit dev` that loses its port to another process
//! is relaunched on a fresh one, and a boot that fails for any other reason is not.
//! The first port is held busy by `ports::hold_busy`, so the child's own `bind` fails
//! with `EADDRINUSE`. Each Node under test is run.

use std::panic::{AssertUnwindSafe, catch_unwind};

use crate::node_boot::{Boot, nodes_under_test, prepared_app};
use crate::ports::{free_port, hold_busy};

/// A plain Node entry: its `plain.mjs` answers `plain` on every path.
const PLAIN_BLASTFILE: &str =
    "app \"plain\"\n\nentrypoint node \"plain.mjs\"\n\nview site \"/*\" {}\n";

#[test]
fn a_boot_that_loses_its_port_is_relaunched_on_a_fresh_one() {
    let nodes = nodes_under_test();
    let project = prepared_app("node-ws", "port-race", &nodes[0], PLAIN_BLASTFILE, &[]);
    for node in &nodes {
        let line = node.version.as_str();
        let env = [("BLASTIT_NODE", node.path.display().to_string())];
        let held = hold_busy();
        let mut calls = 0_u32;
        let (boot, _first) = Boot::start_on_ports(
            || {
                calls += 1;
                if calls == 1 { held } else { free_port() }
            },
            &project,
            &format!("port-race-{line}"),
            &env,
            &[],
            "/",
        );
        assert_ne!(
            boot.port, held,
            "{line}: the boot answered on the port another process held"
        );
        assert_eq!(
            calls, 2,
            "{line}: the first boot lost its port and the second one served"
        );
        assert_eq!(
            boot.get("/").body,
            "plain",
            "{line}: the view serves on the fresh port"
        );
    }
}

/// A boot that fails for a reason other than the port is not relaunched: its Node is
/// a path that does not exist, so `blastit dev` refuses before it binds anything, and
/// the boot fails after one attempt with its own message.
#[test]
fn a_boot_that_fails_for_another_reason_is_not_relaunched() {
    let nodes = nodes_under_test();
    let project = prepared_app(
        "node-ws",
        "port-race-refused",
        &nodes[0],
        PLAIN_BLASTFILE,
        &[],
    );
    let missing = [("BLASTIT_NODE", "/nonexistent/node".to_owned())];
    let mut calls = 0_u32;
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        Boot::start_on_ports(
            || {
                calls += 1;
                free_port()
            },
            &project,
            "port-race-refused",
            &missing,
            &[],
            "/",
        )
    }));
    let Err(payload) = outcome else {
        panic!("a boot whose Node does not exist must not serve");
    };
    let text = payload
        .downcast_ref::<String>()
        .cloned()
        .unwrap_or_default();
    assert!(
        text.contains("before serving"),
        "the refusal names the boot's exit:\n{text}"
    );
    assert_eq!(
        calls, 1,
        "a refusal that is not EADDRINUSE is not relaunched"
    );
}
