//! Critical: the Node view's `view.chan` stream, frame by frame (ADR-0018 points 2,
//! 3 and 8; node2shell items 5 and 8).
//!
//! Real `node` and the real addon answer real `blastit-frame` bytes over a
//! `UnixStream::pair()`. Allowed paths (a body through `WINDOW` credit, the
//! handler the export names) and denied or failing paths (a cancel, a failure
//! before and after the head, an upgrade) are both checked, and a secret inside
//! a thrown error never reaches the wire or stderr.

mod common;

use blastit_frame::{DoneOutcome, Frame};
use common::{Case, Host};

const CASES: &[(&str, Case)] = &[
    (
        "a_request_body_flows_through_window_credit",
        a_request_body_flows_through_window_credit,
    ),
    (
        "cancel_releases_the_stream_and_the_view_survives",
        cancel_releases_the_stream_and_the_view_survives,
    ),
    (
        "a_failure_after_the_head_is_resp_abort_then_done_errored",
        a_failure_after_the_head_is_resp_abort_then_done_errored,
    ),
    (
        "a_failure_before_the_head_is_500_with_no_detail",
        a_failure_before_the_head_is_500_with_no_detail,
    ),
    (
        "an_upgrade_is_403_and_never_reaches_the_app",
        an_upgrade_is_403_and_never_reaches_the_app,
    ),
    (
        "the_handler_export_wins_over_default",
        the_handler_export_wins_over_default,
    ),
    (
        "a_body_method_without_a_length_is_restated_as_chunked",
        a_body_method_without_a_length_is_restated_as_chunked,
    ),
    (
        "a_double_slash_target_cannot_move_the_host_the_app_sees",
        a_double_slash_target_cannot_move_the_host_the_app_sees,
    ),
    (
        "an_absolute_form_target_never_reaches_the_app",
        an_absolute_form_target_never_reaches_the_app,
    ),
    (
        "a_client_cannot_set_the_scheme_the_app_sees",
        a_client_cannot_set_the_scheme_the_app_sees,
    ),
    (
        "a_response_header_with_crlf_is_refused_by_the_real_validation",
        a_response_header_with_crlf_is_refused_by_the_real_validation,
    ),
];

const HOST_ECHO: &str = r#"export default {
  fetch(req) {
    const url = new URL(req.url);
    return Response.json({ host: url.host, path: url.pathname });
  },
};
"#;

const SCHEME_ECHO: &str = r#"export default function handler(req, res) {
  res.end(String(req.headers['x-blastit-scheme']));
}
"#;

const CRLF_HEADER: &str = r#"export default function handler(req, res) {
  res.setHeader('x-bad', 'ok\r\nSet-Cookie: injected=1');
  res.end('body');
}
"#;

const BODY_BYTES: usize = 2 * 1024 * 1024;
const FRAME_BYTES: usize = 256 * 1024;
const WINDOW: usize = 1024 * 1024;

const COUNT_BODY: &str = r#"export default async function handler(req, res) {
  let bytes = 0;
  for await (const chunk of req) bytes += chunk.length;
  res.setHeader('content-type', 'text/plain');
  res.end(`got ${bytes}`);
}
"#;

const HANG_OR_OK: &str = r#"export default function handler(req, res) {
  if (req.url === '/hang') return;
  res.end('alive');
}
"#;

const MID_STREAM: &str = r#"export default async function handler(req, res) {
  res.write('partial');
  await new Promise((resolve) => setTimeout(resolve, 20));
  throw new Error('boom');
}
"#;

const SECRET_ERROR: &str = r#"export default async function handler() {
  throw new Error('hunter2-credential in the message');
}
"#;

const UPGRADE_CHECK: &str = r#"export default function handler(req, res) {
  res.end('app ran');
}
"#;

const FRAMING_ECHO: &str = r#"export default function handler(req, res) {
  res.end(`${req.method} ${req.headers['transfer-encoding'] ?? 'none'} ${req.httpVersion}`);
}
"#;

const EXPORTS: &str = r#"export const handler = (req, res) => res.end('handler');
export default (req, res) => res.end('default');
"#;

fn main() {
    match common::host() {
        Ok(host) => common::run(CASES, &host),
        Err(reason) => {
            println!("FAIL host: {reason}");
            std::process::exit(1);
        }
    }
}

/// Boots a view for `entry_source` and returns it past its `READY`.
fn boot(host: &Host, name: &str, entry_source: &str) -> Result<common::Launched, String> {
    let root = common::scratch(name)?;
    let entry = root.join("app/entry.mjs");
    common::write_file(&entry, entry_source)?;
    let runtime = common::prepare(host, &root.join("boot"), &entry)?;
    let mut launched = common::launch(&runtime, &root.join("work"), common::swapped_env())?;
    launched.wire.ready()?;
    Ok(launched)
}

fn a_request_body_flows_through_window_credit(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "window", COUNT_BODY)?;
    let head = common::head(
        "POST",
        "/count",
        &[("content-length", &BODY_BYTES.to_string())],
    );
    launched.wire.send(&head, 1)?;
    // The sender may put `INITIAL_WINDOW` bytes on the wire before any credit.
    let chunk = vec![b'x'; FRAME_BYTES];
    for _ in 0..(WINDOW / FRAME_BYTES) {
        launched.wire.send(&Frame::ReqBody(chunk.clone()), 1)?;
    }
    // The view grants that credit back as the app reads it.
    let mut granted = 0_usize;
    while granted < WINDOW {
        match launched.wire.recv()? {
            (1, Frame::Window { bytes }) => granted += bytes as usize,
            (1, other) => return Err(format!("expected WINDOW, got {other:?}")),
            _ => {}
        }
    }
    for _ in 0..(WINDOW / FRAME_BYTES) {
        launched.wire.send(&Frame::ReqBody(chunk.clone()), 1)?;
    }
    launched.wire.send(&Frame::ReqEnd, 1)?;
    let reply = launched.wire.reply(1)?;
    common::kill_and_reap(launched.pid);
    if reply.status != 200 {
        return Err(format!("status {}", reply.status));
    }
    let text = String::from_utf8_lossy(&reply.body).into_owned();
    if text != format!("got {BODY_BYTES}") {
        return Err(format!("the app read {text:?}, not every byte"));
    }
    if reply.done != Some(DoneOutcome::Completed) {
        return Err(format!("DONE was {:?}", reply.done));
    }
    Ok(())
}

fn cancel_releases_the_stream_and_the_view_survives(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "cancel", HANG_OR_OK)?;
    launched.wire.send(&common::head("GET", "/hang", &[]), 5)?;
    launched.wire.send(&Frame::Cancel, 5)?;
    let cancelled = launched.wire.reply(5)?;
    if cancelled.done != Some(DoneOutcome::Aborted) {
        return Err(format!(
            "a cancelled stream closed with {:?}",
            cancelled.done
        ));
    }
    launched.wire.send(&common::head("GET", "/", &[]), 6)?;
    let after = launched.wire.reply(6)?;
    common::kill_and_reap(launched.pid);
    if after.status != 200 || after.body != b"alive" {
        return Err(format!(
            "the view did not serve after a cancel: {}",
            after.status
        ));
    }
    Ok(())
}

fn a_failure_after_the_head_is_resp_abort_then_done_errored(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "midstream", MID_STREAM)?;
    launched.wire.send(&common::head("GET", "/", &[]), 1)?;
    let reply = launched.wire.reply(1)?;
    common::kill_and_reap(launched.pid);
    if reply.status != 200 || reply.body != b"partial" {
        return Err(format!("status {} body {:?}", reply.status, reply.body));
    }
    if !reply.aborted {
        return Err("a response that broke off after its head sent no RESP_ABORT".to_owned());
    }
    if reply.done != Some(DoneOutcome::Errored) {
        return Err(format!("DONE was {:?}, not errored", reply.done));
    }
    Ok(())
}

fn a_failure_before_the_head_is_500_with_no_detail(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "secret", SECRET_ERROR)?;
    launched.wire.send(&common::head("GET", "/", &[]), 1)?;
    let reply = launched.wire.reply(1)?;
    common::kill_and_reap(launched.pid);
    let stderr = common::stderr_text(launched.stderr);
    if reply.status != 500 || reply.body != b"handler failed" {
        return Err(format!("status {} body {:?}", reply.status, reply.body));
    }
    if String::from_utf8_lossy(&reply.body).contains("hunter2") {
        return Err("the error text reached the client".to_owned());
    }
    if stderr.contains("hunter2") {
        return Err(format!(
            "the error text reached the view's stderr: {stderr}"
        ));
    }
    if !stderr.contains("failed: Error") {
        return Err(format!("the failure names no class: {stderr}"));
    }
    Ok(())
}

fn an_upgrade_is_403_and_never_reaches_the_app(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "upgrade", UPGRADE_CHECK)?;
    let headers = [("upgrade", "websocket"), ("connection", "upgrade")];
    launched
        .wire
        .send(&common::head("GET", "/ws", &headers), 1)?;
    let reply = launched.wire.reply(1)?;
    common::kill_and_reap(launched.pid);
    if reply.status != 403 {
        return Err(format!("an upgrade got {}, not 403", reply.status));
    }
    if reply.body.windows(7).any(|window| window == b"app ran") {
        return Err("an upgrade reached the application".to_owned());
    }
    Ok(())
}

/// F6 at the facade: blastit-http drops a chunked request's `Transfer-Encoding`, so
/// a POST with no length reaches the app restated as chunked, while a GET keeps
/// "no body" and a POST that names its length is left alone.
fn a_body_method_without_a_length_is_restated_as_chunked(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "framing", FRAMING_ECHO)?;
    launched.wire.send(&common::head("POST", "/", &[]), 1)?;
    launched.wire.send(&Frame::ReqEnd, 1)?;
    let post = launched.wire.reply(1)?;
    launched.wire.send(&common::head("GET", "/", &[]), 2)?;
    let get = launched.wire.reply(2)?;
    launched
        .wire
        .send(&common::head("POST", "/", &[("content-length", "3")]), 3)?;
    launched.wire.send(&Frame::ReqBody(b"abc".to_vec()), 3)?;
    launched.wire.send(&Frame::ReqEnd, 3)?;
    let sized = launched.wire.reply(3)?;
    common::kill_and_reap(launched.pid);
    let text = |reply: &common::Reply| String::from_utf8_lossy(&reply.body).into_owned();
    if text(&post) != "POST chunked 1.1" {
        return Err(format!(
            "a POST without a length reached the app as {:?}",
            text(&post)
        ));
    }
    if text(&get) != "GET none 1.1" {
        return Err(format!("a GET gained a framing header: {:?}", text(&get)));
    }
    if text(&sized) != "POST none 1.1" {
        return Err(format!(
            "a POST with a length was re-framed: {:?}",
            text(&sized)
        ));
    }
    Ok(())
}

fn the_handler_export_wins_over_default(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "exports", EXPORTS)?;
    launched.wire.send(&common::head("GET", "/", &[]), 1)?;
    let reply = launched.wire.reply(1)?;
    common::kill_and_reap(launched.pid);
    let stderr = common::stderr_text(launched.stderr);
    if reply.body != b"handler" {
        return Err(format!("served {:?}, not the handler export", reply.body));
    }
    if !stderr.contains("serving the handler export") {
        return Err(format!("the boot line does not name the export: {stderr}"));
    }
    Ok(())
}

/// `//evil.example/x` is origin-form with a doubled slash. The request URL an adapter
/// builds from it must keep the client's Host header, and the path must stay a path.
fn a_double_slash_target_cannot_move_the_host_the_app_sees(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "double-slash", HOST_ECHO)?;
    launched.wire.send(
        &common::head("GET", "//evil.example/x", &[("host", "app.test")]),
        1,
    )?;
    let reply = launched.wire.reply(1)?;
    common::kill_and_reap(launched.pid);
    let text = String::from_utf8_lossy(&reply.body).into_owned();
    if reply.status != 200 || !text.contains("\"host\":\"app.test\"") {
        return Err(format!("the app saw another host: {} {text}", reply.status));
    }
    if !text.contains("\"path\":\"/evil.example/x\"") {
        return Err(format!("the path changed shape: {text}"));
    }
    Ok(())
}

/// An absolute-form target names its own origin. Nothing on this origin may answer
/// it, so the view refuses it with `400` and the application never runs.
fn an_absolute_form_target_never_reaches_the_app(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "absolute-form", HOST_ECHO)?;
    launched.wire.send(
        &common::head("GET", "http://evil.example/x", &[("host", "app.test")]),
        1,
    )?;
    let reply = launched.wire.reply(1)?;
    common::kill_and_reap(launched.pid);
    if reply.status != 400 {
        return Err(format!(
            "an absolute-form target got {}, not 400",
            reply.status
        ));
    }
    if String::from_utf8_lossy(&reply.body).contains("evil.example") {
        return Err("the application saw the absolute-form target".to_owned());
    }
    Ok(())
}

/// A client's own `x-blastit-scheme` is dropped, and the app sees only the scheme the
/// connection was terminated with (`ADR-0018` F5: the origin protocol comes from it).
fn a_client_cannot_set_the_scheme_the_app_sees(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "scheme-spoof", SCHEME_ECHO)?;
    launched.wire.send(
        &common::head(
            "GET",
            "/",
            &[("host", "app.test"), ("x-blastit-scheme", "https")],
        ),
        1,
    )?;
    let reply = launched.wire.reply(1)?;
    common::kill_and_reap(launched.pid);
    let text = String::from_utf8_lossy(&reply.body).into_owned();
    if text != "http" {
        return Err(format!("the app saw the client's scheme: {text:?}"));
    }
    Ok(())
}

/// An app-set header with CR and LF is a second response's worth of bytes on the wire.
/// The view sends it (its facade does not check), and the real response validation in
/// `blastit-http` must refuse it, so the client never sees it.
fn a_response_header_with_crlf_is_refused_by_the_real_validation(
    host: &Host,
) -> Result<(), String> {
    let mut launched = boot(host, "crlf-header", CRLF_HEADER)?;
    launched
        .wire
        .send(&common::head("GET", "/", &[("host", "app.test")]), 1)?;
    let head = loop {
        match launched.wire.recv()? {
            (1, Frame::RespHead(head)) => break head,
            (1, other) => {
                common::kill_and_reap(launched.pid);
                return Err(format!("expected RESP_HEAD, got {other:?}"));
            }
            _ => {}
        }
    };
    common::kill_and_reap(launched.pid);
    let injected = head
        .headers
        .iter()
        .any(|(name, value)| name == b"x-bad" && value.contains(&b'\n'));
    if !injected {
        return Err("the view did not send the CRLF header; the case proves nothing".to_owned());
    }
    match blastit_http::validate_response_head(&head) {
        Err(blastit_http::ResponseDefect::HeaderValue) => Ok(()),
        other => Err(format!(
            "a CRLF header was not refused by blastit-http: {other:?}"
        )),
    }
}
