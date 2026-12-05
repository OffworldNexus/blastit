//! Routing a new request: its head, its route and its first admission (§2.4, R12, R16).

use super::mounts::Resolution;
#[cfg(feature = "static")]
use super::mounts::StaticHead;
use super::request::RequestHead;
use super::response::retry_after_seconds;
use super::*;

impl Scheduler {
    /// Routes a new request whose head was not decoded, then dispatches or
    /// queues it (§2.4).
    ///
    /// Only `http.chan` reaches here (see [`Scheduler::on_http`]). The head is
    /// parsed just far enough to route it and to resolve its fair-queue flow,
    /// and the raw payload is kept for the view: everything the scheduler does
    /// not read — scheme, server name and port, and every header the app sees —
    /// reaches the view byte for byte, and no header is copied into an owned
    /// `Vec` on the way.
    pub(super) fn begin_raw(
        &mut self,
        stream_id: u32,
        raw: RawFrame,
    ) -> Result<(), SchedulerError> {
        self.admit_raw(stream_id, raw, None)
    }

    /// Routes a request whose raw frame arrived, then admits it (§2.4, R12, R16).
    ///
    /// `REQ_HEAD` and `WS_CONNECT` share this path (ADR-0018 point 8). `offered`
    /// is `Some` exactly for an upgrade, with the subprotocols the client offered:
    /// an upgrade has no body, and it is refused `501` on any route whose view
    /// does not take websockets.
    pub(super) fn admit_raw(
        &mut self,
        stream_id: u32,
        raw: RawFrame,
        offered: Option<Vec<String>>,
    ) -> Result<(), SchedulerError> {
        let upgrade = offered.is_some();
        if self.requests.contains_key(&stream_id) {
            // http's contract is that a stream id is not reused while it is in
            // flight; anything else would let one request inherit another's
            // worker slot, so it is fatal rather than guessed at.
            return Err(SchedulerError::protocol(format!(
                "http.chan reused stream id {stream_id} while it was still in flight"
            )));
        }
        // http encodes from a typed `Frame`, so a head that does not parse is a
        // bug in this build, not a peer's fault (§3.1).
        let head = if upgrade {
            ReqHeadView::parse_prefix(&raw.payload).map(|(head, _)| head)
        } else {
            ReqHeadView::parse(&raw.payload)
        }
        .map_err(SchedulerError::Frame)?;
        let request_id = self.next_request_id();
        // The event's one clock: `arrived` and the flow the queue stamps are
        // read from it, so a request cannot age against two clocks at once.
        let now = Instant::now();
        let resolution = self.resolve(&head);
        // D5: the flow is resolved once per request, from the raw peer and the
        // headers, and it is the *same* resolution the front end used for
        // `REMOTE_ADDR`. It is resolved for a routed request before the request
        // is queued or refused, exactly as before. The queue is given this
        // event's clock, so what it stamps and what it later compares are one
        // clock.
        let flow = match &resolution {
            Resolution::Routed { .. } => self.queue.resolve_view(head.peer_addr(), &head, now),
            _ => None,
        };
        // `R12`: the head alone decides whether this route may have a body at
        // all, and `R16`: `raw` streams with zero buffering. It is planned from
        // the view, before the payload is moved into the request, so the
        // headers are never copied out to be read.
        let plan = if upgrade {
            Ok(BodyPlan::StreamPassthrough)
        } else {
            self.plan_request_body(&head, &resolution)
        };
        // Design §4.3 steps 3–4, and §4.4's `has_body`: on a route with
        // `[route.static]` the head is also decoded to segments here — before a
        // slot, a queue entry or any descriptor — so a `..` or a dotfile is
        // answered without ever reaching `admit_ready`.
        #[cfg(feature = "static")]
        let static_head = if upgrade {
            None
        } else {
            self.static_head(&head, &resolution)
        };
        // The few head fields routing and the `request` event need, copied out
        // before the raw payload is moved into the request.
        let facts = RequestHead {
            method: head.method().to_vec(),
            target: head.target().to_vec(),
            remote_addr: head.remote_addr().to_string(),
        };
        let mut request = Request::new(stream_id, request_id, facts, raw, now);
        request.ws = offered.map(WsStream::connecting);
        match resolution {
            Resolution::Bad => {
                self.requests.insert(stream_id, request);
                self.reject(
                    stream_id,
                    400,
                    "Bad Request",
                    "bad request\n",
                    Outcome::Unmatched,
                    None,
                )
            }
            #[cfg(feature = "static")]
            Resolution::MountRefused => {
                // §9.2 step 0: a shape the resolver refuses is a `400` before
                // any mount or view is consulted.
                self.requests.insert(stream_id, request);
                self.refuse_static(stream_id, 400, None)
            }
            #[cfg(feature = "static")]
            Resolution::Hidden => {
                // §9.2 step 0: the full path is a dotfile or a PHP source
                // before any mount or view is consulted, and no view may answer
                // it.
                self.requests.insert(stream_id, request);
                self.refuse_static(stream_id, 404, None)
            }
            Resolution::MethodNotAllowed { allow } => {
                // §9.2 step 4: a view's pattern matched and no view declared
                // this method.
                self.requests.insert(stream_id, request);
                self.refuse_static(stream_id, 405, Some(allow.as_bytes()))
            }
            Resolution::Health => {
                self.requests.insert(stream_id, request);
                self.respond(stream_id, 200, "OK", "ok", None)?;
                self.finish_immediately(stream_id, Outcome::Ok)
            }
            // An upgrade is answered by a Node view or not at all: a route that
            // takes no websockets is `501`, and an unrouted path is `404` (never
            // the `--learn` fallback, which serves plain requests only).
            Resolution::Routed { route, .. } if upgrade && !self.upgrades(route) => {
                self.requests.insert(stream_id, request);
                self.reject(
                    stream_id,
                    501,
                    "Not Implemented",
                    "not implemented\n",
                    Outcome::Unmatched,
                    None,
                )
            }
            Resolution::Unrouted { .. } if upgrade => {
                self.requests.insert(stream_id, request);
                self.reject(
                    stream_id,
                    404,
                    "Not Found",
                    "not found\n",
                    Outcome::Unmatched,
                    None,
                )
            }
            Resolution::Unrouted { path, .. } => {
                request.path_info = Some(path);
                // §9.2 step 1/3: a mount that claims the path answers its file
                // or its `fallback` even when no view matched. It takes a slot
                // exactly like a routed static request, and a miss that reaches
                // step 4 is a `404` (or the `--learn` fallback).
                #[cfg(feature = "static")]
                if let Some(StaticHead::Resolve {
                    mount,
                    segments,
                    has_body,
                    if_none_match,
                }) = static_head
                {
                    request.static_pending = true;
                    request.static_mount = Some(mount);
                    request.static_parts = Some(segments);
                    request.static_has_body = has_body;
                    request.static_if_none_match = if_none_match;
                    request.body_plan = BodyPlan::AllowEmptyOnly;
                    request.body_ready = true;
                    self.requests.insert(stream_id, request);
                    return self.admit_ready(stream_id);
                }
                self.requests.insert(stream_id, request);
                if self.cfg.learn_mode {
                    // `--learn` never short-circuits an unrouted request: it is
                    // served by the app one at a time so its SQL can be
                    // attributed to `ObsTarget::Unrouted` (`R26`).
                    let retry_after = retry_after_seconds(self.cfg.queue_timeout);
                    if self.learn_fallback_queue.len() >= self.cfg.queue_size {
                        return self.reject(
                            stream_id,
                            503,
                            "Service Unavailable",
                            "queue full\n",
                            Outcome::QueueFull,
                            Some(retry_after),
                        );
                    }
                    if let Some(request) = self.requests.get_mut(&stream_id) {
                        request.queued_since = Some(now);
                    }
                    self.learn_fallback_queue.push_back(stream_id);
                    self.pump_learn_fallback()
                } else {
                    self.reject(
                        stream_id,
                        404,
                        "Not Found",
                        "not found\n",
                        Outcome::Unmatched,
                        None,
                    )
                }
            }
            Resolution::Routed {
                route,
                rule,
                path_info,
                ..
            } => {
                request.route = Some(route);
                request.rule = Some(rule);
                request.path_info = Some(path_info);
                // D5: the flow was resolved once, from the raw peer and the
                // headers of this request's head, before it was moved here —
                // and it is the *same* resolution the front end used for
                // `REMOTE_ADDR`, stamped by the queue with this event's clock.
                request.flow = flow;
                // §9.2 steps 1–2: a mount's file answers first and a miss falls
                // through to this view. The request is admitted at the head; the
                // plan is still computed (a miss that forwards needs it) but its
                // error is *stored*, not answered: the mount's method/body gate
                // outranks a codec error on a path a file answers.
                #[cfg(feature = "static")]
                if let Some(StaticHead::Resolve {
                    mount,
                    segments,
                    has_body,
                    if_none_match,
                }) = static_head
                {
                    request.static_pending = true;
                    request.static_mount = Some(mount);
                    request.static_parts = Some(segments);
                    request.static_has_body = has_body;
                    request.static_if_none_match = if_none_match;
                    request.body_plan = match plan {
                        Ok(plan) => plan,
                        // Nothing is buffered or transcoded for a static
                        // answer; the plan's error is what the view answers
                        // when the mount misses.
                        Err(_) => BodyPlan::AllowEmptyOnly,
                    };
                    request.body_plan_error = plan.err();
                    request.body_ready = true;
                    self.requests.insert(stream_id, request);
                    return self.admit_ready(stream_id);
                }
                // `R12`/`R16`: `plan` was decided from the same head, and `Err`
                // carries the status a body this route will not take is
                // answered with.
                let plan = match plan {
                    Ok(plan) => plan,
                    Err(status) => {
                        self.requests.insert(stream_id, request);
                        return self.refuse_body(stream_id, status);
                    }
                };
                request.body_plan = plan;
                // `R12` from the other end: only a `raw` route may see its head
                // before `REQ_END`, because it forwards every byte as it
                // arrives (`R16`). An `AllowEmptyOnly` route that reaches a
                // view holds no body at all, and nothing in the head can prove
                // a chunked — or not yet arrived — body empty: `REQ_END` is the
                // one proof. Until it arrives the request is not body-ready, so
                // it cannot be dispatched and no view can answer the head this
                // request must instead `413` on the first body byte. A
                // `Buffer` body is collected until it transcodes or overflows.
                // Both wait under `queued_since`, which bounds a body that
                // never ends (`expire_queue`, `503 queue timeout`) instead of
                // parking the request — and both are counted against
                // `queue_size` here, because a request waiting for a body is a
                // request a peer is holding open, exactly like one in the
                // admission queue. Without that count a peer could park an
                // unbounded number of heads, each holding its raw payload.
                let waiting = !matches!(plan, BodyPlan::StreamPassthrough);
                request.body_ready = !waiting;
                if waiting {
                    request.queued_since = Some(now);
                }
                self.requests.insert(stream_id, request);
                let over_capacity = if !waiting {
                    false
                } else if matches!(plan, BodyPlan::Buffer { .. }) {
                    // A structured body is buffered up to
                    // `BLASTIT_MAX_BODY_BYTES` and transcoded before the view
                    // sees a byte.
                    self.buffering_count() >= self.cfg.queue_size
                } else {
                    // An empty-only request holds no bytes, but it holds its
                    // stream: the same bound, for the same reason.
                    self.awaiting_end_count() >= self.cfg.queue_size
                };
                if over_capacity {
                    return self.reject(
                        stream_id,
                        503,
                        "Service Unavailable",
                        "queue full\n",
                        Outcome::QueueFull,
                        Some(retry_after_seconds(self.cfg.queue_timeout)),
                    );
                }
                if waiting {
                    return Ok(());
                }
                self.admit_ready(stream_id)
            }
        }
    }
}
