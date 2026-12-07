//! Inbound frames from `http.chan`, `view.chan` and `ctl.chan`, and the
//! bounded queues that carry outbound frames towards each peer.

use super::*;

impl Scheduler {
    /// Handles one `http.chan` frame.
    pub(super) fn on_http(&mut self, event: HttpIn) -> Result<(), SchedulerError> {
        let (id, raw) = match event {
            HttpIn::Closed => {
                self.http_closed = true;
                return Ok(());
            }
            // http is blastit's own code: bytes that are not frames mean the
            // build is broken, not that a peer misbehaved (§3.1).
            HttpIn::Failed(error) => return Err(SchedulerError::Frame(error)),
            HttpIn::Frame { id, raw } => (id, raw),
        };
        // A `REQ_HEAD` is read where it lies and forwarded verbatim, so the
        // scheduler never copies and re-encodes a header it will not look at.
        //
        // This is safe *only* for `http.chan`: http is blastit's own Rust code
        // — no Python, no attacker input — and it encodes from a typed `Frame`,
        // so its bytes are well-formed by construction. `view.chan` must NOT
        // take this shortcut: it carries frames from a sandboxed, potentially
        // compromised process, and `on_view` still receives them fully decoded
        // from the strict `read_frames`, which validates every field. Do not
        // apply this trick to the view channel.
        if raw.ty == TypeCode::ReqHead.code() {
            return self.begin_raw(id, raw);
        }
        if raw.ty == TypeCode::WsConnect.code() {
            return self.begin_ws(id, raw);
        }
        let frame = match raw.into_frame() {
            Ok(frame) => frame,
            // A non-head payload that does not decode is a bug in this build,
            // exactly like any other decode error.
            Err(error) => return Err(SchedulerError::Frame(error)),
        };
        // Websocket frames, and a body or an end on a websocket, are judged by the
        // stream's phase (ADR-0018 point 8).
        let websocket = matches!(
            frame,
            Frame::WsRecv(_) | Frame::WsPong(_) | Frame::WsDisconnect { .. } | Frame::WsOpened
        ) || (matches!(frame, Frame::ReqBody(_) | Frame::ReqEnd)
            && self.ws_phase(id).is_some());
        if websocket {
            return self.http_ws_frame(id, frame);
        }
        match frame {
            Frame::ReqBody(body) => self.request_body(id, body),
            Frame::ReqEnd => self.request_end(id),
            Frame::Cancel => self.client_cancel(id),
            Frame::Window { bytes } => self.client_window(id, bytes),
            // http never sends a response frame, and its head was handled
            // above; count anything else and move on.
            _ => {
                self.dropped += 1;
                Ok(())
            }
        }
    }

    /// Handles one `view.chan` frame, or the loss of a view process.
    pub(super) fn on_view(&mut self, event: ViewIn) -> Result<(), SchedulerError> {
        let (key, id, frame) = match event {
            ViewIn::Closed { key } => {
                self.view_gone(key);
                return Ok(());
            }
            ViewIn::Frame { key, id, frame } => (key, id, frame),
        };
        // Once a websocket is accepted, a response frame on it is a protocol fault.
        if matches!(
            frame,
            Frame::RespHead(_)
                | Frame::RespBody(_)
                | Frame::RespEnd
                | Frame::RespEndCost { .. }
                | Frame::RespAbort { .. }
        ) && self
            .dispatch
            .get(&(key, id))
            .is_some_and(|&stream_id| self.ws_accepted(stream_id))
        {
            return self.ws_violation(key, id);
        }
        match frame {
            Frame::RespHead(head) if self.view_ws_phase(key, id) == Some(WsPhase::Connecting) => {
                self.ws_refusal(key, id, head)
            }
            Frame::WsAccept {
                subprotocol,
                headers,
            } => self.ws_accept(key, id, subprotocol, headers),
            Frame::WsSend(output) => self.ws_send(key, id, output),
            Frame::WsConnect { .. }
            | Frame::WsRecv(_)
            | Frame::WsPong(_)
            | Frame::WsDisconnect { .. }
            | Frame::WsOpened => self.ws_violation(key, id),
            Frame::Ready => self.view_ready(key),
            Frame::Done { outcome } => self.view_done(key, id, outcome),
            Frame::RespEnd => self.view_end(key, id, None),
            Frame::RespEndCost { cost } => self.view_end(key, id, Some(cost)),
            Frame::Cost { cpu_ns } => self.view_cost(key, id, cpu_ns),
            Frame::RespHead(head) => self.view_head(key, id, head),
            Frame::RespBody(body) => self.view_body(key, id, body),
            Frame::RespAbort { reason } => self.view_abort(key, id, &reason),
            Frame::Window { bytes } => self.view_window(key, id, bytes),
            // A view may only address its own requests: drop anything else.
            _ => {
                self.dropped += 1;
                Ok(())
            }
        }
    }

    /// Handles one `ctl.chan` message from init.
    pub(super) fn on_ctl(
        &mut self,
        message: Ctl,
        fd: Option<OwnedFd>,
    ) -> Result<(), SchedulerError> {
        match message {
            Ctl::Spawned { route, pid } => self.view_spawned(route as usize, pid, fd),
            Ctl::Exited { route, pid, .. } => {
                self.view_exited(ViewKey {
                    route: route as usize,
                    pid,
                });
                Ok(())
            }
            Ctl::Drain => self.begin_drain(false),
            Ctl::ReloadDrain => self.begin_drain(true),
            // One save, one transaction over every pool (§4.6).
            Ctl::Reload => self.reload(),
            // A save that does not load, and the save that loads again (#643).
            Ctl::DevError { detail } => self.dev_error_set(&detail),
            Ctl::DevOk => {
                self.dev_error = None;
                Ok(())
            }
            // The scheduler is the only sender of these.
            other => Err(SchedulerError::protocol(format!(
                "unexpected {} on ctl.chan",
                other.type_code().name()
            ))),
        }
    }

    /// Starts a drain: no admission and no spawn from now on. `reload` marks a
    /// reload's drain, whose unserved requests are handed back (`Frame::Retry`)
    /// rather than refused.
    fn begin_drain(&mut self, reload: bool) -> Result<(), SchedulerError> {
        self.draining = true;
        self.reload_drain = reload;
        self.drain_deadline = Some(Instant::now() + self.cfg.request_timeout);
        // Every open websocket ends `1001` now, and the drain waits for each
        // one's disconnect (ADR-0018 point 8).
        self.ws_drain()
    }

    /// Queues a frame towards http.
    pub(super) fn http_push(&mut self, id: u32, frame: Frame) -> Result<(), SchedulerError> {
        match self.http_out.push(id, frame) {
            Ok(()) => Ok(()),
            Err(PushError::Overflow { bytes, cap }) => {
                Err(SchedulerError::overflow("http.chan", bytes, cap))
            }
            Err(PushError::Closed) => {
                // The writer is gone: http has closed its end.
                self.http_closed = true;
                Ok(())
            }
            Err(PushError::Frame(error)) => Err(SchedulerError::Frame(error)),
        }
    }

    /// Queues a control message towards init.
    pub(super) fn ctl_push(&mut self, message: Ctl) -> Result<(), SchedulerError> {
        match self.ctl_out.push(0, Frame::Ctl(message)) {
            Ok(()) => Ok(()),
            Err(PushError::Overflow { bytes, cap }) => {
                Err(SchedulerError::overflow("ctl.chan", bytes, cap))
            }
            Err(PushError::Closed) => Err(SchedulerError::closed()),
            Err(PushError::Frame(error)) => Err(SchedulerError::Frame(error)),
        }
    }

    /// Queues a frame towards one view.
    ///
    /// A view whose queue is full is not worth waiting for: it is recycled, and
    /// its requests fail, rather than letting one process hold up the loop.
    pub(super) fn view_push(
        &mut self,
        key: ViewKey,
        id: u32,
        frame: Frame,
    ) -> Result<(), SchedulerError> {
        let Some(out) = self.view_out(key) else {
            return Ok(());
        };
        match out.push(id, frame) {
            Ok(()) => Ok(()),
            Err(PushError::Closed) => {
                self.view_gone(key);
                Ok(())
            }
            Err(PushError::Overflow { .. }) | Err(PushError::Frame(_)) => {
                self.retire(key, RetireReason::Other(CREDIT_OVERFLOW.to_string()))
            }
        }
    }

    /// Queues a raw frame towards one view, the same way [`Scheduler::view_push`]
    /// does but without re-encoding it.
    ///
    /// The byte cap is charged as [`crate::task::Outbound::push_raw`]'s own
    /// size, which is the size the frame will take on the wire, so recycling a
    /// view is decided against the same budget as a decoded frame.
    pub(super) fn view_push_raw(
        &mut self,
        key: ViewKey,
        raw: RawFrame,
    ) -> Result<(), SchedulerError> {
        let Some(out) = self.view_out(key) else {
            return Ok(());
        };
        match out.push_raw(raw) {
            Ok(()) => Ok(()),
            Err(PushError::Closed) => {
                self.view_gone(key);
                Ok(())
            }
            Err(PushError::Overflow { .. }) => {
                self.retire(key, RetireReason::Other(CREDIT_OVERFLOW.to_string()))
            }
            // `push_raw` does not encode, so it cannot report a frame error;
            // treat one as the build bug it would be.
            Err(PushError::Frame(error)) => Err(SchedulerError::Frame(error)),
        }
    }
}
