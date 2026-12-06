#![allow(clippy::unwrap_used, clippy::expect_used)]
//! `SIGTERM` ends an open websocket with close `1001` before `blastit dev` exits
//! (ADR-0018 point 8), through the real binary over a real TCP socket.
//!
//! The app accepts every upgrade and never speaks (`common/silent_ws.rs`), so the only
//! frame the client receives is the drain's close. A browser answers a close with its
//! own close, and the client does the same; the process must then exit `0`. The leg
//! boots on the shared `Boot` and signals and waits on its process through
//! `Boot::terminate` and `Boot::wait_exit`.
//!
//! No TESTING_PLAN story covers shutdown yet, so this leg maps to ADR-0018 point 8
//! alone.

use std::time::Duration;

use blastit_testkit::wait;

use crate::node_boot::{Boot, node_env, nodes_under_test, prepared_app};
use crate::silent_ws::SILENT;
use crate::ws_wire::{Msg, OP_CLOSE, open_accepted};

const BLASTFILE: &str =
    "app \"sigterm\"\n\nentrypoint node \"sigterm.mjs\"\n\nview site \"/*\" {}\n";

#[test]
fn sigterm_closes_an_open_websocket_1001_before_blastit_dev_exits() {
    let nodes = nodes_under_test();
    let project = prepared_app(
        "node-ws",
        "sigterm",
        &nodes[0],
        BLASTFILE,
        &[("sigterm.mjs", SILENT)],
    );
    for node in &nodes {
        let line = node.version.as_str();
        let env = node_env(&node.path, &[]);
        let mut dev = Boot::start_with(&project, &format!("sigterm-{line}"), &env, &[], "/");
        let mut socket = open_accepted(dev.port, "/", &[])
            .unwrap_or_else(|err| panic!("{line}: upgrade /: {err}\n{}", dev.log()));
        socket
            .set_read_timeout(Some(Duration::from_secs(15)))
            .unwrap();

        dev.terminate();
        match socket.next() {
            Ok(Msg::Close(1001, _)) => {}
            other => panic!(
                "{line}: after SIGTERM the open socket must close 1001 (going away), got {other:?}\n{}",
                dev.log()
            ),
        }
        // A browser answers a close with its own close, and so does this client.
        socket
            .send(OP_CLOSE, &1001_u16.to_be_bytes())
            .unwrap_or_else(|err| panic!("{line}: answer the close: {err}\n{}", dev.log()));

        let status = dev.wait_exit(wait::PATIENCE).unwrap_or_else(|| {
            panic!(
                "{line}: blastit dev did not exit within {:?} of SIGTERM:\n{}",
                wait::PATIENCE,
                dev.log()
            )
        });
        assert!(
            status.success(),
            "{line}: blastit dev exits 0 after a drain, got {status}\n{}",
            dev.log()
        );
    }
}
