//! Round trips of what the scheduler emits for the websocket budget (ADR-0018
//! points 7 and 8): `process.unowned`, and a `request` whose outcome is `debt_cap`.
//! The oracle is the encoder itself: a line that decodes and re-encodes to the same
//! bytes is a line the decoder reads as the encoder wrote it.

#![allow(clippy::expect_used)]

use crate::{
    Component, Event, EventKind, Outcome, ProcessUnowned, RequestInfo, UnownedAction, decode_json,
    encode_json, encode_pretty,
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

#[test]
fn a_debt_cap_outcome_survives_a_json_round_trip() {
    let info = RequestInfo::from_target("GET", "/chat").with_outcome(Outcome::DebtCap);
    let event = Event::now(Component::Scheduler, EventKind::Request(info)).with_route("app");
    let line = encode_json(&event);
    assert!(line.contains("\"debt_cap\""), "{line}");
    let back = decode_json(&line).expect("the line decodes");
    assert_eq!(encode_json(&back), line);
}
