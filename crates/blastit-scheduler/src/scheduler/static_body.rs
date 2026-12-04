//! Serving a static mount's answer: the head, the bounded body pump, the
//! refusals, and the slot they hand back. A build without `static` keeps the
//! stubs the view path calls.

use super::*;

impl Scheduler {
    /// Pushes a static head and starts its body pump (design §4.6).
    ///
    /// Only the status and the header **names** are ever recorded anywhere:
    /// `StaticResponse` has no `Debug` on purpose, and a header
    /// value may be content-derived, so the response is never formatted.
    #[cfg(feature = "static")]
    pub(super) fn serve_static(
        &mut self,
        stream_id: u32,
        root: &StaticRoot,
        file: StaticFile,
        method: &[u8],
        if_none_match: Option<&[u8]>,
    ) -> Result<(), SchedulerError> {
        let StaticResponse {
            status,
            reason,
            headers,
            body,
        } = root.respond(file, method, if_none_match);
        let has_body = body.is_some();
        let head = RespHead {
            status,
            reason: reason.as_bytes().to_vec(),
            headers,
        };
        self.http_push(stream_id, Frame::RespHead(head))?;
        if let Some(request) = self.requests.get_mut(&stream_id) {
            request.head_sent = true;
            request.status = status;
            request.static_body = body;
            // Nothing of the app's plan survives an answer: a served path never
            // buffers, transcodes or forwards, whatever the head declared.
            request.body_plan = BodyPlan::AllowEmptyOnly;
            request.body_plan_error = None;
        }
        if has_body {
            self.pump_static(stream_id)
        } else {
            // `HEAD` and `304`: the head is the whole answer, and no read is
            // ever spawned for it.
            self.finish_static(stream_id)
        }
    }

    /// Pumps one static body on the existing credit/window path (design §4.6).
    ///
    /// Steps 1–3 of the design, in order: a body with nothing left ends the
    /// response **before** any read; a read in flight is waited for; otherwise,
    /// with credit available, the [`StaticBody`] moves into one blocking
    /// `pread`, whose result comes back over `static_in`. Nothing here loops or
    /// spawns a thread per request: one read is ever outstanding per slot, and
    /// `slots <= max_workers` is therefore the reader bound as well.
    #[cfg(feature = "static")]
    pub(super) fn pump_static(&mut self, stream_id: u32) -> Result<(), SchedulerError> {
        let Some(request) = self.requests.get(&stream_id) else {
            return Ok(());
        };
        if request.complete {
            return Ok(());
        }
        let Some(body) = request.static_body.as_ref() else {
            return Ok(());
        };
        let remaining = body.len.saturating_sub(body.offset);
        if remaining == 0 {
            // Step 1: a zero-length file is an ordinary `200` with
            // `Content-Length: 0` and no body frame; the slot goes back here,
            // before any read.
            return self.finish_static(stream_id);
        }
        if request.pumping || request.download_credit == 0 {
            // Step 3: wait for the read result or for `WINDOW`.
            return Ok(());
        }
        // Step 2: one `pread` of at most the remaining bytes, the credit http
        // granted, one frame and one chunk — never more than any of them.
        let want = usize::try_from(remaining)
            .unwrap_or(usize::MAX)
            .min(usize::try_from(request.download_credit).unwrap_or(usize::MAX))
            .min(self.cfg.frame_limits.max_payload())
            .min(STATIC_CHUNK_BYTES);
        if want == 0 {
            // A read of nothing can never advance the offset: it would push an
            // empty frame and ask again, leaving the response to be answered by
            // `request_timeout` instead of the read that had already failed.
            // Fail closed, on the same rule as a short read (design §4.6).
            return self.abort_static(stream_id);
        }
        let body = match self.requests.get_mut(&stream_id) {
            Some(request) if request.static_body.is_some() => {
                request.pumping = true;
                request.static_body.take()
            }
            _ => None,
        };
        let Some(body) = body else {
            return Ok(());
        };
        let sender = self.static_in.clone();
        tokio::task::spawn_blocking(move || {
            // A `pread` on a stalled mount cannot be cancelled, which is why the
            // body travels with the read: the scheduler's slot stays charged
            // until this result arrives.
            let file = std::fs::File::from(body.file);
            let mut buf = vec![0u8; want];
            let result = file.read_at(&mut buf, body.offset);
            let file: OwnedFd = file.into();
            let body = StaticBody {
                file,
                offset: body.offset,
                len: body.len,
            };
            // The scheduler may be gone (a shutdown): the frame is dropped with
            // the body then, which closes the descriptor.
            let _ = sender.blocking_send(StaticRead {
                stream_id,
                body,
                want,
                result: result.map(|read| {
                    buf.truncate(read);
                    buf
                }),
            });
        });
        Ok(())
    }

    /// One finished static read: push its bytes, or abort the response.
    ///
    /// The short-read rule is design §4.6's: a body is never truncated under a
    /// `Content-Length` the head already promised, so an error or fewer bytes
    /// than were asked for is `RespAbort` and never a silently short `200`.
    #[cfg(feature = "static")]
    pub(super) fn on_static_read(&mut self, read: StaticRead) -> Result<(), SchedulerError> {
        let stream_id = read.stream_id;
        let forward = match self.requests.get_mut(&stream_id) {
            Some(request) => {
                // The read result is what clears `pumping`: only now may the
                // slot be handed back (design §4.6).
                request.pumping = false;
                !request.complete
            }
            None => {
                // A request that is already gone: nothing may answer it, and
                // its body is dropped with the descriptor.
                self.dropped += 1;
                return Ok(());
            }
        };
        let mut body = read.body;
        let bytes = match read.result {
            Ok(bytes) if forward && bytes.len() == read.want => bytes,
            _ => {
                drop(body);
                if forward {
                    return self.abort_static(stream_id);
                }
                return self.release_finished_static(stream_id);
            }
        };
        let count = bytes.len() as u64;
        body.offset = body.offset.saturating_add(count);
        if let Some(request) = self.requests.get_mut(&stream_id) {
            request.static_body = Some(body);
            request.download_credit = request
                .download_credit
                .saturating_sub(u32::try_from(bytes.len()).unwrap_or(u32::MAX));
            request.bytes_out = request.bytes_out.saturating_add(count);
        }
        self.http_push(stream_id, Frame::RespBody(bytes))?;
        self.pump_static(stream_id)
    }

    /// Ends a static response whose bytes are all out: `RESP_END`, the slot and
    /// the request.
    #[cfg(feature = "static")]
    pub(super) fn finish_static(&mut self, stream_id: u32) -> Result<(), SchedulerError> {
        self.http_push(stream_id, Frame::RespEnd)?;
        if let Some(request) = self.requests.get_mut(&stream_id) {
            request.complete = true;
            request.static_body = None;
            if !request.cancelled {
                request.outcome = Outcome::Ok;
            }
        }
        self.mark_finished(stream_id);
        self.release_finished_static(stream_id)
    }

    /// Aborts a static response whose bytes cannot be delivered in full.
    ///
    /// The head is always out before a read is spawned, so this is always a
    /// `RESP_ABORT` and never a second status. §8.1's outcome list is closed and
    /// has no "the responder failed" member, so this reports `view_died`: the
    /// response died mid-stream, exactly as a view's thread would.
    #[cfg(feature = "static")]
    pub(super) fn abort_static(&mut self, stream_id: u32) -> Result<(), SchedulerError> {
        self.http_push(
            stream_id,
            Frame::RespAbort {
                reason: STATIC_READ_FAILED.to_string(),
            },
        )?;
        if let Some(request) = self.requests.get_mut(&stream_id) {
            request.complete = true;
            request.static_body = None;
            request.outcome = Outcome::ViewDied;
        }
        self.mark_finished(stream_id);
        self.release_finished_static(stream_id)
    }

    /// Charges, logs and releases one static request that is over.
    ///
    /// The slot goes back exactly once — [`Scheduler::release_static_slot`] is
    /// the only place that decrements it, and it is a no-op on a request that
    /// already let go — and the request is only dropped when it did.
    #[cfg(feature = "static")]
    pub(super) fn release_finished_static(&mut self, stream_id: u32) -> Result<(), SchedulerError> {
        // The last byte — or the abort — is where the cost is fixed, exactly as
        // a streamed view response does at its `RESP_END`.
        self.charge(stream_id);
        self.emit_request(stream_id);
        if self.release_static_slot(stream_id) {
            self.release(stream_id);
        }
        Ok(())
    }

    /// The three calls the view path makes into the responder, in a build
    /// without `static`.
    ///
    /// [`run`] refuses a manifest that declares a mount in that build
    /// ([`SchedulerError::StaticNotCompiled`]), so no request ever matches a
    /// mount, sets `static_pending`, or holds a static body: each of these is
    /// unreachable, and "nothing to do" is what the compiler is told.
    #[cfg(not(feature = "static"))]
    pub(super) fn dispatch_static(&mut self, _stream_id: u32) -> Result<(), SchedulerError> {
        Ok(())
    }

    /// See the `static` build's `pump_static`.
    #[cfg(not(feature = "static"))]
    pub(super) fn pump_static(&mut self, _stream_id: u32) -> Result<(), SchedulerError> {
        Ok(())
    }

    /// See the `static` build's `on_static_read`: nothing ever sends on that
    /// channel, so this is never called.
    #[cfg(not(feature = "static"))]
    pub(super) fn on_static_read(&mut self, _read: StaticReadMsg) -> Result<(), SchedulerError> {
        Ok(())
    }
}
