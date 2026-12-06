//! Critical: the order of a Node view's frames around each `COST` (ADR-0018 point 7, #220).
//!
//! Every frame a stream sends to the scheduler is preceded by a `COST` for the CPU the
//! stream spent since its last send, the CPU is paid before the stream's `DONE`, and no
//! frame follows that `DONE`. Checked over real `view.chan` bytes for a completed
//! response, an errored one, a cancelled one and a websocket echo with its close, and for
//! each answer the view gives before a stream's head: a websocket to an app with no
//! `upgrade` export, a target that is not origin-form, a handler that throws before accept,
//! a plain request that asks for an upgrade, and a websocket cancelled before accept.

mod common;

use std::path::Path;
use std::time::Duration;

use blastit_frame::{DoneOutcome, Frame};
use common::cost::{self, Step, cost_after, cost_before, cost_precedes_a_frame};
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
    (
        "a_websocket_without_an_upgrade_export_is_refused_403_then_done",
        a_websocket_without_an_upgrade_export_is_refused_403_then_done,
    ),
    (
        "a_request_with_a_non_origin_target_is_refused_400_then_done",
        a_request_with_a_non_origin_target_is_refused_400_then_done,
    ),
    (
        "a_handler_that_throws_before_accept_is_refused_500_then_done",
        a_handler_that_throws_before_accept_is_refused_500_then_done,
    ),
    (
        "a_plain_request_asking_for_an_upgrade_is_refused_403_then_done",
        a_plain_request_asking_for_an_upgrade_is_refused_403_then_done,
    ),
    (
        "a_websocket_cancelled_before_accept_ends_aborted_with_nothing_after",
        a_websocket_cancelled_before_accept_ends_aborted_with_nothing_after,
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

/// Boots the view on `entry`, written as `source` under `root`, past its `READY`, runs
/// `check` on it and stops the view. A failing case names the view's stderr.
fn with_view(
    host: &Host,
    root: &Path,
    entry: &Path,
    source: &str,
    check: fn(&mut Launched) -> Result<(), String>,
) -> Result<(), String> {
    common::write_file(entry, source)?;
    let runtime = common::prepare(host, &root.join("boot"), entry)?;
    let mut launched = common::launch(&runtime, &root.join("work"), common::swapped_env())?;
    let ready = launched.wire.ready();
    let outcome = ready.and_then(|()| check(&mut launched));
    common::kill_and_reap(launched.pid);
    let stderr = common::stderr_text(launched.stderr);
    outcome.map_err(|err| format!("{err}; the view said: {stderr}"))
}

/// The HTTP app, as a fresh project's entry under `name`.
fn with_http_app(
    host: &Host,
    name: &str,
    check: fn(&mut Launched) -> Result<(), String>,
) -> Result<(), String> {
    let root = common::scratch(name)?;
    with_view(host, &root, &root.join("app/entry.mjs"), APP, check)
}

/// The websocket app, beside the locked `ws` install, under `name`.
fn with_ws_app(
    host: &Host,
    name: &str,
    check: fn(&mut Launched) -> Result<(), String>,
) -> Result<(), String> {
    let libs = cost::ws_libs()?;
    let root = common::scratch(name)?;
    with_view(host, &root, &libs.join("cost-ws-echo.mjs"), WS_APP, check)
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

/// The frames of `reply` by name, COST frames left out.
fn names(reply: &Reply) -> Vec<&'static str> {
    reply
        .steps
        .iter()
        .filter_map(|step| match step {
            Step::Frame(name) => Some(*name),
            Step::Cost(_) => None,
        })
        .collect()
}

/// The frames of `reply` by name, COST frames left out, must be `want`.
fn expect_frames(reply: &Reply, want: &[&str]) -> Result<(), String> {
    let got = names(reply);
    if got == want {
        return Ok(());
    }
    Err(format!("the frames were {got:?}, not {want:?}"))
}

/// The reply must carry `status` and close with `done`.
fn expect_head_and_done(reply: &Reply, status: u16, done: DoneOutcome) -> Result<(), String> {
    if reply.status == status && reply.done == Some(done) {
        return Ok(());
    }
    Err(format!(
        "status {} with DONE {:?}, not {status} with {done:?}",
        reply.status, reply.done
    ))
}

fn a_response_sends_its_cost_before_its_first_frame_and_nothing_after_done(
    host: &Host,
) -> Result<(), String> {
    with_http_app(host, "wire-response", response_then_settle)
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
    with_http_app(host, "wire-errored", errored_then_settle)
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
    with_http_app(host, "wire-cancelled", cancel_mid_response)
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
        .any(|step| matches!(step, Step::Frame("RESP_END")))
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
    with_ws_app(host, "wire-websocket", echo_and_close)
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

fn a_websocket_without_an_upgrade_export_is_refused_403_then_done(
    host: &Host,
) -> Result<(), String> {
    with_http_app(host, "wire-no-upgrade", refused_403_websocket)
}

/// The app has no `upgrade` export, so the handshake is refused 403 before accept.
fn refused_403_websocket(launched: &mut Launched) -> Result<(), String> {
    launched.wire.send(&cost::ws_connect("/"), 1)?;
    let reply = cost::replies(&mut launched.wire, &[1])?.remove(0);
    expect_frames(&reply, &["RESP_HEAD", "RESP_END", "DONE"])?;
    expect_head_and_done(&reply, 403, DoneOutcome::Completed)?;
    settled(launched, &reply)
}

fn a_request_with_a_non_origin_target_is_refused_400_then_done(host: &Host) -> Result<(), String> {
    with_http_app(host, "wire-non-origin", non_origin_400)
}

/// A target that is not origin-form names no path on the origin: refused 400, and the
/// application never sees it.
fn non_origin_400(launched: &mut Launched) -> Result<(), String> {
    launched
        .wire
        .send(&common::head("GET", "http://evil.example/x", &[]), 1)?;
    let reply = cost::replies(&mut launched.wire, &[1])?.remove(0);
    expect_frames(&reply, &["RESP_HEAD", "RESP_END", "DONE"])?;
    expect_head_and_done(&reply, 400, DoneOutcome::Completed)?;
    settled(launched, &reply)
}

fn a_handler_that_throws_before_accept_is_refused_500_then_done(host: &Host) -> Result<(), String> {
    with_ws_app(host, "wire-throws", throws_before_accept_500)
}

/// The handler throws before accept: a 500 with no detail, the body the view writes.
fn throws_before_accept_500(launched: &mut Launched) -> Result<(), String> {
    launched.wire.send(&cost::ws_connect("/throw"), 1)?;
    let reply = cost::replies(&mut launched.wire, &[1])?.remove(0);
    expect_frames(&reply, &["RESP_HEAD", "RESP_BODY", "RESP_END", "DONE"])?;
    expect_head_and_done(&reply, 500, DoneOutcome::Completed)?;
    if reply.body != b"handler failed" {
        return Err(format!("the 500 body was {:?}", reply.body));
    }
    settled(launched, &reply)
}

fn a_plain_request_asking_for_an_upgrade_is_refused_403_then_done(
    host: &Host,
) -> Result<(), String> {
    with_http_app(host, "wire-plain-upgrade", plain_upgrade_403)
}

/// A plain request that asks for an upgrade is refused 403: a real websocket arrives as
/// WS_CONNECT, never as a request.
fn plain_upgrade_403(launched: &mut Launched) -> Result<(), String> {
    let asks = common::head(
        "GET",
        "/",
        &[("upgrade", "websocket"), ("connection", "Upgrade")],
    );
    launched.wire.send(&asks, 1)?;
    let reply = cost::replies(&mut launched.wire, &[1])?.remove(0);
    expect_frames(&reply, &["RESP_HEAD", "RESP_END", "DONE"])?;
    expect_head_and_done(&reply, 403, DoneOutcome::Completed)?;
    settled(launched, &reply)
}

fn a_websocket_cancelled_before_accept_ends_aborted_with_nothing_after(
    host: &Host,
) -> Result<(), String> {
    with_ws_app(host, "wire-cancel-before-accept", cancelled_before_accept)
}

/// The handler neither accepts nor refuses, and the client cancels: the stream ends
/// aborted, with no head, and nothing follows its DONE.
fn cancelled_before_accept(launched: &mut Launched) -> Result<(), String> {
    launched.wire.send(&cost::ws_connect("/hang"), 1)?;
    launched.wire.send(&Frame::Cancel, 1)?;
    let reply = cost::replies(&mut launched.wire, &[1])?.remove(0);
    expect_frames(&reply, &["DONE"])?;
    expect_head_and_done(&reply, 0, DoneOutcome::Aborted)?;
    settled(launched, &reply)
}
