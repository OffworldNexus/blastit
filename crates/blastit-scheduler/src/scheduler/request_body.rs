//! Request body bytes and `REQ_END`: buffering, transcoding and forwarding (R12–R16).

use super::mounts::header_text;
use super::*;

impl Scheduler {
    /// Records request body bytes: forwards them when the request is
    /// dispatched, holds them while it waits.
    ///
    /// Credit is what bounds the held bytes: http may not send more than the
    /// view has granted (§3.1), so a queued request can hold at most
    /// `INITIAL_WINDOW` bytes and other streams keep flowing.
    pub(super) fn request_body(
        &mut self,
        stream_id: u32,
        body: Vec<u8>,
    ) -> Result<(), SchedulerError> {
        let Some(request) = self.requests.get(&stream_id) else {
            self.dropped += 1;
            return Ok(());
        };
        if request.complete {
            return Ok(());
        }
        match request.body_plan {
            // A route that accepts no body may see `REQ_END`, never a byte
            // (`R12`, `ADR-0006`).
            BodyPlan::AllowEmptyOnly => {
                if body.is_empty() {
                    return Ok(());
                }
                self.refuse_body(stream_id, 413)
            }
            BodyPlan::StreamPassthrough => {
                let view = request.view;
                let allowed = request.upload_credit as u64;
                if body.len() as u64 > allowed {
                    return self.http_credit_violation(stream_id);
                }
                let count = body.len() as u64;
                if let Some(request) = self.requests.get_mut(&stream_id) {
                    request.bytes_in += count;
                    request.upload_credit -= body.len() as u32;
                }
                match view {
                    Some((key, id)) => self.view_push(key, id, Frame::ReqBody(body)),
                    None => {
                        if let Some(request) = self.requests.get_mut(&stream_id) {
                            request.body.push(body);
                        }
                        Ok(())
                    }
                }
            }
            // `R14`/`R15`: the whole body is validated and re-encoded before a
            // view sees it, so it is buffered here — bounded, and with the
            // consumed credit handed back so an upload may exceed one window.
            BodyPlan::Buffer { .. } => {
                let allowed = request.upload_credit as u64;
                if body.len() as u64 > allowed {
                    return self.http_credit_violation(stream_id);
                }
                let total = request.bytes_in.saturating_add(body.len() as u64);
                if total > self.cfg.max_body_bytes {
                    return self.refuse_body(stream_id, 413);
                }
                let credit = u32::try_from(body.len()).unwrap_or(u32::MAX);
                let count = body.len() as u64;
                if let Some(request) = self.requests.get_mut(&stream_id) {
                    request.bytes_in += count;
                    request.upload_credit = request
                        .upload_credit
                        .saturating_sub(credit)
                        .saturating_add(credit);
                    request.body.push(body);
                }
                // The scheduler consumed those bytes, so the client may send
                // that much more while the body is still being collected.
                if credit > 0 {
                    self.http_push(stream_id, Frame::Window { bytes: credit })?;
                }
                Ok(())
            }
        }
    }

    /// Forwards `REQ_END`, or remembers it for a queued request.
    pub(super) fn request_end(&mut self, stream_id: u32) -> Result<(), SchedulerError> {
        let Some(request) = self.requests.get(&stream_id) else {
            self.dropped += 1;
            return Ok(());
        };
        if request.complete || request.end_seen {
            return Ok(());
        }
        if let BodyPlan::Buffer { codec } = request.body_plan {
            // The body is complete: canonicalise it before dispatch so the view
            // only ever sees valid, re-encoded bytes and no stale framing
            // headers (`R14`, `R15`).
            //
            // The head reached here as the raw payload (see
            // [`Scheduler::begin_raw`]). Canonicalising replaces the framing
            // headers the client sent, so this is the one place that has to
            // decode it — the re-encoded head is what the view then reads.
            // Routes with no ingress configured take the streaming path below
            // and never touch their head's bytes.
            let Some(raw) = request.raw.as_ref() else {
                // A buffered request keeps its raw head until dispatch; losing
                // it would be a bug in this build, not a peer's fault.
                return Err(SchedulerError::protocol(
                    "a buffered request reached REQ_END without its raw head",
                ));
            };
            let mut head = match raw.decode().map_err(SchedulerError::Frame)? {
                Frame::ReqHead(head) => head,
                _ => {
                    return Err(SchedulerError::protocol(
                        "a request's raw head did not decode as REQ_HEAD",
                    ));
                }
            };
            let id = raw.id;
            let method = String::from_utf8_lossy(&head.method).into_owned();
            let content_type = header_text(&head, b"content-type");
            let raw_body: Vec<u8> = request.body.iter().flatten().copied().collect();
            if raw_body.len() as u64 > self.cfg.max_body_bytes {
                return self.refuse_body(stream_id, 413);
            }
            let transcoded =
                match transcode_buffered(codec, &method, content_type.as_deref(), &raw_body) {
                    Ok(body) => body,
                    Err(reject) => return self.refuse_body(stream_id, reject.status()),
                };
            apply_transcoded_headers(
                &mut head.headers,
                transcoded.content_type,
                transcoded.bytes.len(),
            );
            let head = Frame::ReqHead(head)
                .to_raw(id)
                .map_err(SchedulerError::Frame)?;
            // A request already waiting for a slot keeps its one queue entry,
            // its `queued_since` and its timeout: `enqueue` would list a FIFO
            // id a second time (the `VecDeque` does not dedupe), so the
            // transcoded body is what the walk will hand over, not a second
            // admission (design §4.6: "no re-drive").
            let queued = self.queue.contains(stream_id);
            if let Some(request) = self.requests.get_mut(&stream_id) {
                request.raw = Some(head);
                request.body = if transcoded.bytes.is_empty() {
                    Vec::new()
                } else {
                    vec![transcoded.bytes]
                };
                request.end_seen = true;
                request.body_ready = true;
                if !queued {
                    request.queued_since = None;
                }
            }
            if queued {
                return Ok(());
            }
            return self.admit_ready(stream_id);
        }
        if let Some(request) = self.requests.get_mut(&stream_id) {
            request.end_seen = true;
        }
        let Some((view, held)) = self
            .requests
            .get(&stream_id)
            .map(|request| (request.view, !request.body_ready))
        else {
            self.dropped += 1;
            return Ok(());
        };
        // An `AllowEmptyOnly` request was held back at its head precisely so a
        // view could not answer it before the `413`: this empty `REQ_END` is the
        // proof it is empty, so it is here — and nowhere earlier — that it
        // becomes ready and joins admission. Its head-arrival stamp stops
        // counting now: `enqueue` starts the queue clock for a request that has
        // to wait for a slot.
        match view {
            Some((key, id)) => self.view_push(key, id, Frame::ReqEnd),
            None => {
                if !held {
                    return Ok(());
                }
                if let Some(request) = self.requests.get_mut(&stream_id) {
                    request.body_ready = true;
                    request.queued_since = None;
                }
                self.admit_ready(stream_id)
            }
        }
    }
}
