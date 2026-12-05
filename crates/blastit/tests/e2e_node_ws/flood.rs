#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Noisy neighbours on the websocket path (TESTING_PLAN.md "Noisy neighbours cannot
//! starve others": a client that floods websocket messages cannot starve a quiet
//! route on the same view).
//!
//! One socket queues [`FLOOD`] messages at once. Each `burn` message costs the view
//! 20 ms of its own event loop (`ws-echo.mjs`), so the flood is about three seconds of
//! the view's CPU. Two legs:
//!
//! * the active leg, which holds today: every flooded message is echoed, in order and
//!   whole, while quiet `GET`s on the same view keep returning `200`, and the view
//!   keeps its process, with no close on the flooding socket;
//! * the ignored leg, [`a_quiet_get_finishes_while_the_flood_is_still_being_echoed`],
//!   the starvation oracle. It fails on the real binary today, and its `#[ignore]`
//!   reason says what is measured. Run it with `--ignored` to see the failure.
//!
//! What neither leg can prove: the production scheduler closing the socket `1013`
//! once its flow reaches the debt cap. That needs the view to report the CPU it
//! spends (`COST`, issue #220, not yet emitted by the Node view), so the cap is
//! proven only by `crates/blastit-scheduler/tests/websocket_budget.rs`.

use std::time::{Duration, Instant};

use crate::node_boot::{Boot, NodeUnderTest, for_each_node};
use crate::ws_wire::{Msg, Socket, upgrade};

const WS_BLASTFILE: &str = "app \"ws\"\n\nentrypoint node \"ws-echo.mjs\"\n\nview site \"/*\" {}\n";
/// Messages the flooding socket queues at once.
const FLOOD: usize = 150;
/// Quiet `GET`s made while the flood is served.
const QUIET_GETS: usize = 10;
/// How long the flood may take to be echoed in full before the leg fails.
const ECHO_DEADLINE: Duration = Duration::from_secs(120);

/// Reads every echo already waiting on the socket, without waiting for more. Returns
/// how many `burn` echoes arrived, and the close code if the socket closed.
fn take_echoes(socket: &mut Socket) -> (usize, Option<u16>) {
    socket
        .set_read_timeout(Some(Duration::from_millis(1)))
        .unwrap();
    let mut echoes = 0;
    loop {
        match socket.next() {
            Ok(Msg::Text(text)) if text == "burn" => echoes += 1,
            Ok(Msg::Close(code, _)) => return (echoes, Some(code)),
            Ok(other) => panic!("an unexpected message {other:?}"),
            Err(err) if err.is_timeout() => return (echoes, None),
            Err(err) => panic!("the flooding socket: {err}"),
        }
    }
}

/// Opens the flooding socket and queues the whole flood at once.
fn flooded(boot: &Boot, line: &str) -> Socket {
    let (answer, socket) = upgrade(boot.port, "/", &[]).unwrap();
    assert_eq!(answer.status, 101, "{line}: {}", answer.head);
    let mut socket = socket.expect("a 101 carries the socket");
    for _ in 0..FLOOD {
        socket.send_text("burn").unwrap();
    }
    socket
}

/// Every flooded message is echoed, in order and whole, while quiet `GET`s on the
/// same view keep answering `200`; the view keeps its process and the socket stays
/// open (no `1013`: the debt cap needs `COST`, which the Node view does not send yet).
#[test]
fn a_flooding_socket_is_echoed_whole_while_quiet_gets_are_still_answered() {
    for_each_node("node-ws", "ws-flood", WS_BLASTFILE, &[], |boot, node| {
        let line = node.version.as_str();
        let pid = boot.get("/pid").body;
        let mut socket = flooded(boot, line);

        for turn in 0..QUIET_GETS {
            let reply = boot.get("/");
            assert_eq!(
                reply.status,
                200,
                "{line}: quiet GET {turn}:\n{}",
                boot.log()
            );
        }

        let mut echoes = 0;
        let deadline = Instant::now() + ECHO_DEADLINE;
        socket
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        while echoes < FLOOD {
            assert!(
                Instant::now() < deadline,
                "{line}: the flood stalled at {echoes} echoes:\n{}",
                boot.log()
            );
            match socket.next() {
                Ok(Msg::Text(text)) if text == "burn" => echoes += 1,
                Ok(Msg::Close(code, _)) => panic!("{line}: the flood was closed {code}"),
                Ok(other) => panic!("{line}: an unexpected message {other:?}"),
                Err(err) if err.is_timeout() => {}
                Err(err) => panic!("{line}: the flooding socket: {err}"),
            }
        }
        assert_eq!(echoes, FLOOD, "{line}: every flooded message is echoed");
        assert_eq!(
            boot.get("/pid").body,
            pid,
            "{line}: the flood did not restart the view"
        );
    });
}

/// The starvation oracle (TESTING_PLAN.md "Noisy neighbours"): a quiet `GET` made
/// while a flood is queued finishes before the flood has been echoed in full, and
/// within [`QUIET_BOUND`].
///
/// Ignored, because it fails on the real binary: the Node view handles frames in
/// arrival order and the scheduler has no per-flow CPU cost to interleave by until the
/// view reports `COST` (issue #220). Measured on Node 22, 24 and 26: the first quiet
/// `GET` took about 3.0 s, and all 150 echoes had arrived when it returned; the later
/// quiet `GET`s took 1.3–3.7 ms, once the flood had drained.
#[test]
#[ignore = "starvation on the real binary: the quiet GET waits behind the whole queued flood \
            (about 3.0 s, all 150 echoes buffered when it returns) because the Node view is \
            FIFO and sends no COST until issue #220"]
fn a_quiet_get_finishes_while_the_flood_is_still_being_echoed() {
    /// The bound a quiet GET must meet under a flood: well under the flood's 3 s of CPU.
    const QUIET_BOUND: Duration = Duration::from_millis(1500);
    for_each_node(
        "node-ws",
        "ws-flood-strict",
        WS_BLASTFILE,
        &[],
        |boot, node| {
            check_quiet_get_during_flood(boot, node, QUIET_BOUND);
        },
    );
}

fn check_quiet_get_during_flood(boot: &Boot, node: &NodeUnderTest, bound: Duration) {
    let line = node.version.as_str();
    let mut socket = flooded(boot, line);
    let mut echoed = 0;
    for turn in 0..QUIET_GETS {
        let started = Instant::now();
        let reply = boot.get("/");
        let took = started.elapsed();
        assert_eq!(
            reply.status,
            200,
            "{line}: quiet GET {turn}:\n{}",
            boot.log()
        );
        let (more, closed) = take_echoes(&mut socket);
        echoed += more;
        assert!(closed.is_none(), "{line}: the flood was closed");
        assert!(
            took < bound,
            "{line}: quiet GET {turn} took {took:?} under the flood (bound {bound:?})"
        );
        assert!(
            echoed < FLOOD,
            "{line}: quiet GET {turn} finished after the flood was fully echoed ({echoed} of {FLOOD})"
        );
    }
}
