#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Vite's HMR socket through the real `blastit dev` (ADR-0018 points 6 and 8;
//! TESTING_PLAN.md "WebSockets in development": the framework's live-update channel
//! works).
//!
//! The project is a Vite app in middleware mode (`crates/blastit-view-node/tests/
//! fixtures/node-vite`): its entry imports `lib/hot.js`, which is part of Vite's
//! graph. Every Node under test runs each leg against a fresh boot whose `lib/hot.js`
//! is `hot-v1` on disk, so no leg depends on an earlier boot's saves.
//!
//! * the greeting leg: a browser's request of `/lib/hot.js` (which puts the module in
//!   Vite's client graph), then an upgrade of `/` with `Sec-WebSocket-Protocol:
//!   vite-hmr`. The `101` names the subprotocol, and Vite's own socket server greets
//!   with `{"type":"connected"}`, relayed through the upgrade facade;
//! * the update leg: with that socket connected, a save of `lib/hot.js` arrives on it
//!   as Vite's own message about that file (`"type":"update"` or `"type":"full-reload"`,
//!   naming `hot.js`), and `GET /` then answers the saved version exactly. A second
//!   save arrives the same way, once every stale report of the first has been drained,
//!   and the socket is still open after both;
//! * the refusal leg: a plugin whose `watchChange` throws on a marked change. The
//!   view logs the refusal by name, keeps its process and serves the edit, and the next
//!   edit still reaches the client.
//!
//! The chain under test is the one ADR-0018 point 6 names: the supervisor's notice of
//! the save reaches the bootstrap, which runs Vite's change listeners, and Vite's
//! handler sends the update on the client channel the `hmr.server` socket serves.

use std::time::{Duration, Instant};

use crate::node_boot::{Boot, BootSpec, NodeUnderTest, nodes_under_test, prepared_app};
use crate::ws_wire::{Msg, Socket, upgrade};

/// The Vite-mode entry: `server.mjs` imports `lib/hot.js` through Vite's graph.
const VITE_BLASTFILE: &str = "app \"hmr\"\nentrypoint node \"server.mjs\"\n\nview site \"/*\" {}\n";
/// How long one save may take to be reported before it is saved again. Vite's
/// report can trail a save by seconds on a loaded host, so this is generous.
const WAIT_PER_SAVE: Duration = Duration::from_secs(15);
/// How long one edit may take, saves included, before the leg fails.
const DEADLINE: Duration = Duration::from_secs(120);
/// How long one read waits; a wait loop repeats its reads until its limit.
const READ: Duration = Duration::from_millis(500);
/// The text the fixture plugin refuses (`vite.config.js`).
const REFUSED: &str = "throw-on-watch";
/// What the view logs for a change its plugin refused, by error name.
const REFUSAL_LINE: &str = "blastit view: change: Error";

/// The text of `lib/hot.js` for one version.
fn hot_module(version: usize) -> String {
    format!("export const HOT = 'hot-v{version}';\n")
}

fn save(boot: &Boot, text: &str) {
    std::fs::write(boot.project.join("lib/hot.js"), text).expect("save lib/hot.js");
}

/// Runs `body` on each Node under test, each against a fresh boot whose `lib/hot.js`
/// is `hot-v1` before the boot starts.
fn for_each_fresh_boot(test: &str, body: impl Fn(&Boot, &NodeUnderTest)) {
    for_each_fresh_boot_with(test, &[], body);
}

/// [`for_each_fresh_boot`] with `env` added to each boot's environment, such as the
/// log format a leg reads.
fn for_each_fresh_boot_with(
    test: &str,
    env: &[(&str, &str)],
    body: impl Fn(&Boot, &NodeUnderTest),
) {
    let nodes = nodes_under_test();
    let project = prepared_app("node-vite", test, &nodes[0], VITE_BLASTFILE, &[]);
    let spec = BootSpec {
        tag: test,
        env,
        args: &[],
        ready: "/",
    };
    Boot::on_each_node(
        &nodes,
        &project,
        &spec,
        |project| {
            std::fs::write(project.join("lib/hot.js"), hot_module(1)).expect("reset lib/hot.js");
        },
        body,
    );
}

/// A browser's module request for `lib/hot.js`, which must serve `hot-v1`.
fn request_as_a_browser_would(boot: &Boot, line: &str) {
    let module = boot.get("/lib/hot.js");
    assert_eq!(module.status, 200, "{line}: {}", boot.log());
    assert!(
        module.body.contains("'hot-v1'"),
        "{line}: the module is served as hot-v1"
    );
}

/// Opens the HMR socket and consumes Vite's greeting.
fn connected_hmr_socket(boot: &Boot, line: &str) -> Socket {
    let (answer, socket) = upgrade(boot.port, "/", &[("Sec-WebSocket-Protocol", "vite-hmr")])
        .unwrap_or_else(|err| panic!("{line}: the HMR upgrade: {err}\n{}", boot.log()));
    assert_eq!(
        answer.status,
        101,
        "{line}: {}\n{}",
        answer.head,
        boot.log()
    );
    assert!(
        answer.head.contains("Sec-WebSocket-Protocol: vite-hmr"),
        "{line}: the 101 names the subprotocol:\n{}",
        answer.head
    );
    let mut socket = socket.expect("a 101 carries the socket");
    match socket.next() {
        Ok(Msg::Text(text)) => assert!(
            text.contains("\"connected\""),
            "{line}: Vite greets with connected: {text}"
        ),
        other => panic!("{line}: Vite's greeting, got {other:?}\n{}", boot.log()),
    }
    socket.set_read_timeout(Some(READ)).expect("a read timeout");
    socket
}

/// Whether `text` is Vite's own update for the module the legs edit.
fn reports_the_edit(text: &str) -> bool {
    (text.contains("\"type\":\"update\"") || text.contains("\"type\":\"full-reload\""))
        && text.contains("hot.js")
}

/// Polls `GET /` (bounded) until it serves exactly `hot-v<version>`.
fn await_page(boot: &Boot, version: usize, line: &str) {
    let want = format!("hot-v{version}");
    let deadline = Instant::now() + DEADLINE;
    loop {
        let page = boot.get("/");
        if page.status == 200 && page.body == want {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{line}: GET / never served {want} (last {:?}):\n{}",
            page.body,
            boot.log()
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Saves `lib/hot.js` as `hot-v<version>`, from `version` on, until Vite reports a
/// save; a save with no report inside [`WAIT_PER_SAVE`] is saved again as the next
/// version. Returns the version reported, once `GET /` serves it.
fn edit_until_reported(boot: &Boot, socket: &mut Socket, from: usize, line: &str) -> usize {
    let deadline = Instant::now() + DEADLINE;
    let mut version = from;
    loop {
        save(boot, &hot_module(version));
        let until = Instant::now() + WAIT_PER_SAVE;
        while Instant::now() < until {
            match socket.next() {
                Ok(Msg::Text(text)) if reports_the_edit(&text) => {
                    await_page(boot, version, line);
                    return version;
                }
                Ok(Msg::Text(_)) => {}
                Ok(other) => panic!("{line}: the HMR socket sent {other:?}\n{}", boot.log()),
                Err(err) if err.is_timeout() => {}
                Err(err) => panic!("{line}: the HMR socket: {err}\n{}", boot.log()),
            }
        }
        assert!(
            Instant::now() < deadline,
            "{line}: Vite never reported the save of lib/hot.js (v{version}):\n{}",
            boot.log()
        );
        version += 1;
    }
}

/// Reads and discards what the socket sends for `span`, failing if it closes or a
/// read fails for any other reason. Stale reports of earlier saves are drained here.
fn drain_for(socket: &mut Socket, span: Duration, line: &str) {
    let until = Instant::now() + span;
    while Instant::now() < until {
        match socket.next() {
            Ok(Msg::Close(code, _)) => panic!("{line}: the HMR socket closed {code}"),
            Ok(_) => {}
            Err(err) if err.is_timeout() => {}
            Err(err) => panic!("{line}: the HMR socket is not open: {err}"),
        }
    }
}

#[test]
fn vite_hmr_upgrade_is_answered_with_vites_subprotocol_and_greeting() {
    for_each_fresh_boot("vite-hmr", |boot, node| {
        let line = node.version.as_str();
        let page = boot.get("/");
        assert_eq!(page.status, 200, "{line}: {}", boot.log());
        assert_eq!(page.body, "hot-v1", "{line}: the entry loads through Vite");
        request_as_a_browser_would(boot, line);
        let _socket = connected_hmr_socket(boot, line);
    });
}

/// A save of a module in Vite's graph reaches a connected HMR client as Vite's own
/// update, twice, and the socket stays open for both (ADR-0018 point 6).
#[test]
fn vite_hmr_reports_an_edit_of_a_graph_module() {
    for_each_fresh_boot("vite-hmr-edit", |boot, node| {
        let line = node.version.as_str();
        request_as_a_browser_would(boot, line);
        let mut socket = connected_hmr_socket(boot, line);

        let first = edit_until_reported(boot, &mut socket, 2, line);
        drain_for(&mut socket, Duration::from_secs(1), line);
        let second = edit_until_reported(boot, &mut socket, first + 1, line);
        assert!(second > first, "{line}: the second edit is a new save");
        drain_for(&mut socket, Duration::from_secs(1), line);
    });
}

/// A plugin refuses a change: the view logs it by name, keeps the same process and
/// serves the edit, and the next edit still reaches the connected client.
#[test]
fn vite_hmr_survives_a_plugin_that_refuses_a_change() {
    for_each_fresh_boot("vite-hmr-refused", |boot, node| {
        let line = node.version.as_str();
        request_as_a_browser_would(boot, line);
        let pid = boot.get("/pid").body;
        let mut socket = connected_hmr_socket(boot, line);
        let before = edit_until_reported(boot, &mut socket, 2, line);
        drain_for(&mut socket, Duration::from_secs(1), line);

        let refused = before + 1;
        save(boot, &format!("{}// {REFUSED}\n", hot_module(refused)));
        // The socket is drained on each poll of the log, so stale reports never back up.
        boot.await_log_while(REFUSAL_LINE, DEADLINE, line, || {
            drain_for(&mut socket, Duration::from_millis(200), line);
        });
        assert_eq!(
            boot.get("/pid").body,
            pid,
            "{line}: the view kept its process"
        );
        await_page(boot, refused, line);

        let after = edit_until_reported(boot, &mut socket, refused + 1, line);
        assert!(after > refused, "{line}: the next edit reaches the client");
    });
}

/// The log format the pretty legs boot with: the form a developer reads.
const PRETTY: &[(&str, &str)] = &[("BLASTIT_LOG_FORMAT", "pretty")];
/// How long a leg waits for one line of the boot's log to appear.
const AWAIT: Duration = Duration::from_secs(30);

/// The event a pretty log line names: `HH:MM:SS.mmm LEVEL event  summary`, so the third
/// word.
fn pretty_event(line: &str) -> Option<&str> {
    line.split_whitespace().nth(2)
}

/// The pretty lines of the boot's log whose event is `name`, in order.
fn pretty_lines(boot: &Boot, name: &str) -> Vec<String> {
    boot.log()
        .lines()
        .filter(|line| pretty_event(line) == Some(name))
        .map(str::to_owned)
        .collect()
}

/// Every JSON event of `name` the boot has written so far, in order.
fn json_events(boot: &Boot, name: &str) -> Vec<serde_json::Value> {
    boot.log()
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|event| event["event"] == name)
        .collect()
}

/// The first JSON event of `name` that `accept` takes, once the boot has written one.
fn await_json_event(
    boot: &Boot,
    name: &str,
    accept: impl Fn(&serde_json::Value) -> bool,
    line: &str,
) -> serde_json::Value {
    blastit_testkit::wait::until(AWAIT, &format!("{line}: a `{name}` event"), || {
        json_events(boot, name)
            .into_iter()
            .find(|event| accept(event))
            .ok_or_else(|| boot.log())
    })
}

/// No request line of the pretty log reads status `0`: a reader takes `0` for a failure,
/// and an accepted socket is not one.
fn assert_no_request_reads_zero(boot: &Boot, line: &str) {
    let zero: Vec<String> = pretty_lines(boot, "request")
        .into_iter()
        .filter(|request| request.contains("  0  "))
        .collect();
    assert!(
        zero.is_empty(),
        "{line}: a request line reads status 0:\n{}",
        zero.join("\n")
    );
}

/// The client's own close (`1000`); the socket is dropped with it.
fn close_socket(mut socket: Socket, line: &str) {
    socket
        .send(0x8, &1000u16.to_be_bytes())
        .unwrap_or_else(|err| panic!("{line}: the close frame: {err}"));
}

/// The upgrade of Vite's socket is logged with the `101` it was answered with, not the
/// `0` an accepted socket used to show (ADR-0018 point 8).
#[test]
fn vite_hmr_socket_is_logged_as_101_in_the_pretty_log() {
    for_each_fresh_boot_with("vite-hmr-101", PRETTY, |boot, node| {
        let line = node.version.as_str();
        request_as_a_browser_would(boot, line);
        let socket = connected_hmr_socket(boot, line);
        close_socket(socket, line);
        boot.await_log("→ site  101", AWAIT, line);
        assert_no_request_reads_zero(boot, line);
    });
}

/// A save of a module in Vite's graph is a `hot` reload of its one file, the view is
/// refreshed in place and no view process starts (ADR-0018 point 6). A reader who sees
/// `loaded` here takes it for a restart.
#[test]
fn vite_hot_save_is_logged_as_hot_and_starts_no_process_in_the_pretty_log() {
    for_each_fresh_boot_with("vite-hot-pretty", PRETTY, |boot, node| {
        let line = node.version.as_str();
        request_as_a_browser_would(boot, line);
        let mut socket = connected_hmr_socket(boot, line);
        let spawned = pretty_lines(boot, "process.spawned").len();
        edit_until_reported(boot, &mut socket, 2, line);
        boot.await_log("routes=1  reason=hot  files=1", AWAIT, line);
        assert!(
            !pretty_lines(boot, "dev.reload")
                .iter()
                .any(|reload| reload.contains("reason=loaded")),
            "{line}: a hot save is not a loaded reload:\n{}",
            boot.log()
        );
        assert_eq!(
            pretty_lines(boot, "process.spawned").len(),
            spawned,
            "{line}: a hot save starts no view process:\n{}",
            boot.log()
        );
    });
}

/// The same save and socket in the `--json` stream: `dev.reload` says `hot` for its one
/// file, no view process starts, and the upgrade's own `request` event carries `101`.
#[test]
fn vite_hot_save_and_hmr_socket_are_hot_and_101_in_the_json_stream() {
    for_each_fresh_boot("vite-hot-json", |boot, node| {
        let line = node.version.as_str();
        request_as_a_browser_would(boot, line);
        let mut socket = connected_hmr_socket(boot, line);
        let spawned = json_events(boot, "process.spawned").len();
        edit_until_reported(boot, &mut socket, 2, line);
        let reload = await_json_event(boot, "dev.reload", |event| event["reason"] == "hot", line);
        assert_eq!(
            reload["routes"],
            serde_json::json!(["site"]),
            "{line}: {reload}"
        );
        assert_eq!(
            reload["files"].as_array().map(Vec::len),
            Some(1),
            "{line}: {reload}"
        );
        assert!(
            json_events(boot, "dev.reload")
                .iter()
                .all(|event| event["reason"] != "loaded"),
            "{line}: a hot save is not a loaded reload:\n{}",
            boot.log()
        );
        assert_eq!(
            json_events(boot, "process.spawned").len(),
            spawned,
            "{line}: a hot save starts no view process"
        );

        close_socket(socket, line);
        let upgrade = await_json_event(boot, "request", |event| event["status"] == 101, line);
        assert_eq!(upgrade["path"], "/", "{line}: {upgrade}");
        assert!(
            json_events(boot, "request")
                .iter()
                .all(|event| event["status"] != 0),
            "{line}: a request event reads status 0:\n{}",
            boot.log()
        );
    });
}
