//! Critical: the order of a Node view's frames around each `COST` (ADR-0018 point 7, #454).
//!
//! Every frame a stream sends to the scheduler is preceded by a `COST` for the CPU the
//! stream spent since its last send, the CPU is paid before the stream's `DONE`, and no
//! frame follows that `DONE`. Checked over real `view.chan` bytes for a completed
//! response, an errored one, a cancelled one, and a websocket echo with its close.

mod common;

use std::time::Duration;

use blastit_frame::{DoneOutcome, Frame};
use common::cost::{self, cost_after, cost_before, cost_precedes_a_frame};
use common::{Case, Host, Launched, Reply};

const APP: &str = include_str!("fixtures/node-cost/app.mjs");
const WS_APP: &str = include_str!("fixtures/node-cost/ws-echo.mjs");

/// The handlers spin 20 ms before their frame. A COST under this lost that CPU.
const SPIN_FLOOR_NS: u64 = 18_000_000;
/// The websocket echo spins 10 ms per message.
const ECHO_FLOOR_NS: u64 = 9_000_000;
/// How long a finished stream is watched for any frame that should not follow its DONE.
const QUIET: Duration = Duration::from_millis(300);

const CASES: &[(&str, Case)] = &[
    (
        "a_response_sends_its_cost_before_its_first_frame_and_nothing_after_done",
        a_response_sends_its_cost_before_its_first_frame_and_nothing_after_done,
    ),
    (
        "an_errored_response_sends_its_cost_before_resp_abort",
        an_errored_response_sends_its_cost_before_resp_abort,
    ),
    (
        "a_cancelled_response_sends_its_cost_before_done",
        a_cancelled_response_sends_its_cost_before_done,
    ),
    (
        "a_websocket_echo_and_close_send_cost_before_each_ws_send_and_done",
        a_websocket_echo_and_close_send_cost_before_each_ws_send_and_done,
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

/// Boots the HTTP app as a fresh project's entry, past its `READY`.
fn boot(host: &Host, name: &str) -> Result<Launched, String> {
    let root = common::scratch(name)?;
    let entry = root.join("app/entry.mjs");
    common::write_file(&entry, APP)?;
    let runtime = common::prepare(host, &root.join("boot"), &entry)?;
    let mut launched = common::launch(&runtime, &root.join("work"), common::swapped_env())?;
    launched.wire.ready()?;
    Ok(launched)
}

/// Common to every case: each COST is followed by a frame, the stream ends at its DONE,
/// and the view sends nothing more for the finished stream.
fn settled(launched: &mut Launched, reply: &Reply) -> Result<(), String> {
    cost_precedes_a_frame(reply)?;
    launched
        .wire
        .quiet_for(QUIET)
        .map_err(|err| format!("a frame followed the DONE: {err}"))
}

fn a_response_sends_its_cost_before_its_first_frame_and_nothing_after_done(
    host: &Host,
) -> Result<(), String> {
    let mut launched = boot(host, "wire-response")?;
    let outcome = response_then_settle(&mut launched);
    common::kill_and_reap(launched.pid);
    outcome
}

fn response_then_settle(launched: &mut Launched) -> Result<(), String> {
    launched
        .wire
        .send(&common::head("GET", "/spin-then-end", &[]), 1)?;
    let reply = cost::replies(&mut launched.wire, &[1])?.remove(0);
    if reply.status != 200 || reply.done != Some(DoneOutcome::Completed) {
        return Err(format!(
            "status {} with DONE {:?}",
            reply.status, reply.done
        ));
    }
    let before_head = cost_before(&reply, "RESP_HEAD")?;
    if before_head < SPIN_FLOOR_NS {
        return Err(format!(
            "the COST before RESP_HEAD carried {before_head} ns, under the 20 ms the handler spun: {:?}",
            reply.steps
        ));
    }
    settled(launched, &reply)
}

fn an_errored_response_sends_its_cost_before_resp_abort(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "wire-errored")?;
    let outcome = errored_then_settle(&mut launched);
    common::kill_and_reap(launched.pid);
    let stderr = common::stderr_text(launched.stderr);
    outcome.map_err(|err| format!("{err}; the view said: {stderr}"))?;
    if stderr.contains("boom") {
        return Err("the error's text reached the view's stderr".to_owned());
    }
    Ok(())
}

fn errored_then_settle(launched: &mut Launched) -> Result<(), String> {
    launched.wire.send(&common::head("GET", "/fail", &[]), 1)?;
    let reply = cost::replies(&mut launched.wire, &[1])?.remove(0);
    if !reply.aborted || reply.done != Some(DoneOutcome::Errored) {
        return Err(format!(
            "the errored response closed with aborted={} DONE {:?}",
            reply.aborted, reply.done
        ));
    }
    if reply.body != b"a" {
        return Err(format!("the body before the failure was {:?}", reply.body));
    }
    let before_abort = cost_before(&reply, "RESP_ABORT")?;
    if before_abort < SPIN_FLOOR_NS {
        return Err(format!(
            "the COST before RESP_ABORT carried {before_abort} ns: {:?}",
            reply.steps
        ));
    }
    settled(launched, &reply)
}

fn a_cancelled_response_sends_its_cost_before_done(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "wire-cancelled")?;
    let outcome = cancel_mid_response(&mut launched);
    common::kill_and_reap(launched.pid);
    outcome
}

/// The handler sends its first chunk, then spins 20 ms and never ends. The client's
/// CANCEL is read only after that spin, so the CPU is paid in the COST before DONE.
fn cancel_mid_response(launched: &mut Launched) -> Result<(), String> {
    launched
        .wire
        .send(&common::head("GET", "/part-then-spin", &[]), 1)?;
    let mut reply = Reply::default();
    cost::read_until(&mut launched.wire, 1, &mut reply, "RESP_BODY")?;
    launched.wire.send(&Frame::Cancel, 1)?;
    cost::read_until(&mut launched.wire, 1, &mut reply, "DONE")?;
    if reply.done != Some(DoneOutcome::Aborted) {
        return Err(format!(
            "the cancelled response closed with {:?}",
            reply.done
        ));
    }
    if reply
        .steps
        .iter()
        .any(|step| matches!(step, cost::Step::Frame("RESP_END")))
    {
        return Err(format!(
            "a cancelled response sent RESP_END: {:?}",
            reply.steps
        ));
    }
    let after_body = cost_after(&reply, "RESP_BODY")?;
    if after_body < SPIN_FLOOR_NS {
        return Err(format!(
            "the COST after the body carried {after_body} ns, under the 20 ms spun: {:?}",
            reply.steps
        ));
    }
    settled(launched, &reply)
}

fn a_websocket_echo_and_close_send_cost_before_each_ws_send_and_done(
    host: &Host,
) -> Result<(), String> {
    let libs = cost::ws_libs()?;
    let root = common::scratch("wire-websocket")?;
    let entry = libs.join("cost-ws-echo.mjs");
    common::write_file(&entry, WS_APP)?;
    let runtime = common::prepare(host, &root.join("boot"), &entry)?;
    let mut launched = common::launch(&runtime, &root.join("work"), common::swapped_env())?;
    launched.wire.ready()?;
    let outcome = echo_and_close(&mut launched);
    common::kill_and_reap(launched.pid);
    let stderr = common::stderr_text(launched.stderr);
    outcome.map_err(|err| format!("{err}; the view said: {stderr}"))
}

fn echo_and_close(launched: &mut Launched) -> Result<(), String> {
    launched.wire.send(&cost::ws_connect("/echo"), 1)?;
    let mut reply = Reply::default();
    cost::read_until(&mut launched.wire, 1, &mut reply, "WS_ACCEPT")?;
    launched.wire.send(&cost::ws_text("hello"), 1)?;
    cost::read_until(&mut launched.wire, 1, &mut reply, "WS_SEND")?;
    let echo = cost_before(&reply, "WS_SEND")?;
    if echo < ECHO_FLOOR_NS {
        return Err(format!(
            "the COST before the echo carried {echo} ns, under the 10 ms the message spun"
        ));
    }
    launched.wire.send(&Frame::WsDisconnect { code: 1000 }, 1)?;
    cost::read_until(&mut launched.wire, 1, &mut reply, "DONE")?;
    if reply.done != Some(DoneOutcome::Completed) {
        return Err(format!("the echo closed with {:?}", reply.done));
    }
    settled(launched, &reply)
}
