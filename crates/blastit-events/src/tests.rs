//! Round trips of what the scheduler emits for the websocket budget (ADR-0018
//! points 7 and 8): `process.unowned`, and a `request` whose outcome is `debt_cap`,
//! the `runtime` line of an `entrypoint node` boot (ADR-0018 §4, §8.1), and the
//! `websocket` line of an open socket, and the `init.refused` line of a refused boot.
//! The oracle is the encoder itself: a line that
//! decodes and re-encodes to the same bytes is a line the decoder reads as the
//! encoder wrote it.

#![allow(clippy::expect_used)]

use crate::{
    decode_json, encode_json, encode_pretty, Component, Event, EventKind, InitRefused, Outcome,
    ProcessExited, ProcessUnowned, RequestInfo, RetireReason, Runtime, UnownedAction,
    WebSocketOpen,
};

fn unowned(action: UnownedAction) -> Event {
    let info = ProcessUnowned::new(42, 812_300_000, 250_000_000, action);
    Event::now(Component::Scheduler, EventKind::ProcessUnowned(info)).with_route("app")
}

#[test]
fn process_unowned_survives_a_json_round_trip() {
    for action in [UnownedAction::Recycled, UnownedAction::Warned] {
        let line = encode_json(&unowned(action));
        let back = decode_json(&line).expect("the line decodes");
        assert_eq!(encode_json(&back), line);
    }
}

fn init_refused(os_error: Option<i32>) -> Event {
    let refusal = InitRefused::new(
        "binding 127.0.0.1:28998: Address already in use (os error 98)",
        os_error,
    );
    Event::now(Component::Init, EventKind::InitRefused(refusal))
}

#[test]
fn init_refused_survives_a_json_round_trip_with_and_without_os_error() {
    for os_error in [Some(98), None] {
        let line = encode_json(&init_refused(os_error));
        assert_eq!(
            line.contains("\"os_error\":98"),
            os_error.is_some(),
            "os_error is written when, and only when, an OS error caused the refusal: {line}"
        );
        let back = decode_json(&line).expect("the line decodes");
        assert_eq!(encode_json(&back), line);
    }
}

#[test]
fn a_planned_exit_without_status_or_signal_round_trips_and_legacy_exits_decode_unchanged() {
    // init's own SIGKILL ended a view it retired: no status, no signal, a reason.
    let planned = ProcessExited::retired(42, 1000, None, RetireReason::Reload);
    let line = encode_json(
        &Event::now(Component::Init, EventKind::ProcessExited(planned)).with_route("app"),
    );
    assert!(line.contains("\"reason\":\"reload\""), "{line}");
    assert!(
        !line.contains("\"status\"") && !line.contains("\"signal\""),
        "{line}"
    );
    let back = decode_json(&line).expect("the planned exit decodes");
    assert_eq!(encode_json(&back), line);

    // Legacy lines, which name a status or a signal and no reason, decode unchanged.
    let status = r#"{"ts":"2026-12-07T19:39:45.159Z","level":"info","event":"process.exited","component":"init","route":"app","pid":42,"uid":1000,"status":0}"#;
    let signal = r#"{"ts":"2026-12-07T19:39:45.159Z","level":"warn","event":"process.exited","component":"init","route":"app","pid":42,"uid":1000,"signal":9}"#;
    for (legacy, field) in [(status, "\"status\":0"), (signal, "\"signal\":9")] {
        let back = decode_json(legacy).expect("a legacy exit decodes");
        let line = encode_json(&back);
        assert!(line.contains(field) && !line.contains("reason"), "{line}");
        assert_eq!(encode_json(&decode_json(&line).expect("re-decodes")), line);
    }
}

#[test]
fn an_action_word_this_build_does_not_know_is_refused() {
    let line = encode_json(&unowned(UnownedAction::Recycled));
    let bogus = line.replace("\"recycled\"", "\"bogus\"");
    assert_ne!(bogus, line, "the action word was not in the line");
    assert!(
        decode_json(&bogus).is_none(),
        "an unknown action decoded as a guess"
    );
}

#[test]
fn the_pretty_line_reads_in_milliseconds_with_a_verdict() {
    let recycled = encode_pretty(&unowned(UnownedAction::Recycled), false);
    assert!(
        recycled.contains("812.3ms CPU with no request open (limit 250.0ms)"),
        "{recycled}"
    );
    assert!(
        recycled.ends_with("recycled: the next request starts a new process"),
        "{recycled}"
    );
    let warned = encode_pretty(&unowned(UnownedAction::Warned), false);
    assert!(
        warned.ends_with("warned: blastit dev keeps this view running"),
        "{warned}"
    );
}

fn node_runtime(binary: impl Into<String>) -> Event {
    let runtime = Runtime::node("22.11.0", binary);
    Event::now(Component::Init, EventKind::Runtime(runtime))
}

#[test]
fn a_node_runtime_line_survives_a_json_round_trip_and_reads_as_node_then_binary() {
    let event = node_runtime("/usr/bin/node");
    let line = encode_json(&event);
    assert!(line.contains("\"entrypoint\":\"node\""), "{line}");
    assert!(line.contains("\"binary\":\"/usr/bin/node\""), "{line}");
    let back = decode_json(&line).expect("the line decodes");
    assert_eq!(encode_json(&back), line);
    let pretty = encode_pretty(&event, false);
    assert!(
        pretty.ends_with("node 22.11.0  binary /usr/bin/node"),
        "{pretty}"
    );
}

#[test]
fn a_node_runtime_line_whose_binary_is_too_long_is_cut_and_still_decodes_as_node() {
    let long = format!("/opt/{}/node", "n".repeat(crate::MAX_EVENT_BYTES));
    let line = encode_json(&node_runtime(long));
    assert!(line.len() <= crate::MAX_EVENT_BYTES, "{} bytes", line.len());
    let back = decode_json(&line).expect("the cut line decodes");
    assert!(
        matches!(back.kind, EventKind::Runtime(Runtime::Node(_))),
        "the cut line is still a node runtime"
    );
}

#[test]
fn a_debt_cap_outcome_survives_a_json_round_trip() {
    let info = RequestInfo::from_target("GET", "/chat").with_outcome(Outcome::DebtCap);
    let event = Event::now(Component::Scheduler, EventKind::Request(info)).with_route("app");
    let line = encode_json(&event);
    assert!(line.contains("\"debt_cap\""), "{line}");
    let back = decode_json(&line).expect("the line decodes");
    assert_eq!(encode_json(&back), line);
}

/// The `websocket` event of an open socket on `target`, routed to `app`.
fn websocket(target: &str) -> Event {
    let info = WebSocketOpen::from_target("GET", target);
    Event::now(Component::Scheduler, EventKind::WebSocket(info))
        .with_route("app")
        .with_request_id("000001bd00000002")
}

#[test]
fn a_websocket_open_survives_a_json_round_trip_and_drops_its_query_string() {
    let line = encode_json(&websocket("/chat?room=1"));
    assert!(line.contains("\"event\":\"websocket\""), "{line}");
    assert!(line.contains("\"path\":\"/chat\""), "{line}");
    assert!(
        !line.contains("room"),
        "the query string is never logged: {line}"
    );
    let back = decode_json(&line).expect("the line decodes");
    assert_eq!(encode_json(&back), line);
}

#[test]
fn a_websocket_path_too_long_is_cut_and_marked_truncated_and_still_decodes() {
    let long = format!("/{}", "p".repeat(crate::MAX_EVENT_BYTES));
    let line = encode_json(&websocket(&long));
    assert!(line.len() <= crate::MAX_EVENT_BYTES, "{} bytes", line.len());
    assert!(line.contains("\"truncated\":[\"path\"]"), "{line}");
    let back = decode_json(&line).expect("the cut line decodes");
    assert!(
        matches!(back.kind, EventKind::WebSocket(_)),
        "the cut line is still a websocket"
    );
}

#[test]
fn the_pretty_websocket_line_reads_method_path_route_and_open() {
    let plain = encode_pretty(&websocket("/chat?room=1"), false);
    assert!(plain.contains("websocket"), "{plain}");
    assert!(plain.ends_with("WS /chat → app  open"), "{plain}");
    assert!(
        !plain.contains("GET"),
        "the open line reads WS, not the upgrade's method: {plain}"
    );
    let coloured = encode_pretty(&websocket("/chat"), true);
    assert!(coloured.contains("\u{1b}[32mopen"), "{coloured}");
}

#[test]
fn a_websocket_line_missing_its_method_or_its_path_is_refused() {
    let line = encode_json(&websocket("/chat"));
    let no_method = line.replace("\"method\":\"GET\"", "\"other\":1");
    assert_ne!(no_method, line, "the method was not in the line");
    assert!(
        decode_json(&no_method).is_none(),
        "a websocket with no method decoded as a guess"
    );
    let no_path = line.replace("\"path\":\"/chat\"", "\"other\":1");
    assert_ne!(no_path, line, "the path was not in the line");
    assert!(
        decode_json(&no_path).is_none(),
        "a websocket with no path decoded as a guess"
    );
}
