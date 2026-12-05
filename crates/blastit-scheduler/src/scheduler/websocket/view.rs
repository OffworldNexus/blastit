//! The view's websocket frames: a refusal, the accept, its messages and close,
//! and the faults that break their order (ADR-0018 point 8).

use blastit_frame::{RespHead, WsOutput};

use super::super::*;
use super::{WS_FAULT, WsPhase, message_len};

impl Scheduler {
    /// A `RESP_HEAD` before the accept. A `3xx`–`5xx` head is the refusal, an
    /// ordinary answer that ends the upgrade. A `1xx` or `2xx` head would be the
    /// handshake answered by the view itself, which is a fault.
    pub(in crate::scheduler) fn ws_refusal(
        &mut self,
        key: ViewKey,
        id: u32,
        head: RespHead,
    ) -> Result<(), SchedulerError> {
        let Some(&stream_id) = self.dispatch.get(&(key, id)) else {
            self.dropped += 1;
            return Ok(());
        };
        if head.status < 300 {
            return self.ws_fault(stream_id);
        }
        self.set_ws_phase(stream_id, WsPhase::Refused);
        self.forward_head(stream_id, head)
    }

    /// `WS_ACCEPT` from a view: the handshake's answer reaches http, the stream
    /// gives back its worker slot, and `BLASTIT_REQUEST_TIMEOUT` stops.
    ///
    /// The subprotocol must be empty or one the client offered, byte for byte,
    /// and every header must be one `http` can write on the `101`. A violation,
    /// and a second accept, is a fault, and nothing reaches http first.
    pub(in crate::scheduler) fn ws_accept(
        &mut self,
        key: ViewKey,
        id: u32,
        subprotocol: String,
        headers: Vec<(Vec<u8>, Vec<u8>)>,
    ) -> Result<(), SchedulerError> {
        let Some(&stream_id) = self.dispatch.get(&(key, id)) else {
            self.dropped += 1;
            return Ok(());
        };
        let Some(ws) = self
            .requests
            .get(&stream_id)
            .and_then(|request| request.ws.as_ref())
        else {
            return self.ws_violation(key, id);
        };
        let acceptable = ws.phase == WsPhase::Connecting
            && (subprotocol.is_empty() || ws.offered.contains(&subprotocol))
            && accept_headers_ok(&headers);
        if !acceptable {
            return self.ws_fault(stream_id);
        }
        self.http_push(
            stream_id,
            Frame::WsAccept {
                subprotocol,
                headers,
            },
        )?;
        self.set_ws_phase(stream_id, WsPhase::Open);
        if let Some(request) = self.requests.get_mut(&stream_id) {
            request.deadline = None;
            if request.slots {
                request.slots = false;
                self.slots = self.slots.saturating_sub(1);
            }
        }
        Ok(())
    }

    /// `WS_SEND` from a view: a message or a close for the client.
    ///
    /// Before the accept only a close is legal, and it refuses the upgrade. A
    /// send after the view's own close, after `WS_DISCONNECT`, or after a fault
    /// is dropped. A message before the accept, or any send after a refusal
    /// head, breaks the order.
    pub(in crate::scheduler) fn ws_send(
        &mut self,
        key: ViewKey,
        id: u32,
        output: WsOutput,
    ) -> Result<(), SchedulerError> {
        let Some(&stream_id) = self.dispatch.get(&(key, id)) else {
            self.dropped += 1;
            return Ok(());
        };
        let Some(phase) = self.ws_phase(stream_id) else {
            return self.ws_violation(key, id);
        };
        match (phase, output) {
            (WsPhase::Closed | WsPhase::Disconnected | WsPhase::Ended, _) => {
                self.dropped += 1;
                Ok(())
            }
            (WsPhase::Open, output) => {
                // A message is paid for from http's download credit, as a body is
                // (§3.1). A view that sends beyond it gets its socket cut `1013`:
                // the flood is the view's, and the scheduler keeps serving.
                if let WsOutput::Message(message) = &output
                    && !self.spend_download(stream_id, message_len(message))
                {
                    return self.ws_cancel(stream_id, Outcome::ViewDied);
                }
                let close = matches!(output, WsOutput::Close { .. });
                self.http_push(stream_id, Frame::WsSend(output))?;
                if close {
                    self.set_ws_phase(stream_id, WsPhase::Closed);
                    self.close_intake(stream_id);
                }
                Ok(())
            }
            // A close before the handshake is the refusal, and it is the answer
            // the client gets.
            (WsPhase::Connecting, output @ WsOutput::Close { .. }) => {
                self.http_push(stream_id, Frame::WsSend(output))?;
                self.set_ws_phase(stream_id, WsPhase::Refused);
                self.close_intake(stream_id);
                if let Some(request) = self.requests.get_mut(&stream_id) {
                    request.complete = true;
                    request.outcome = Outcome::Unmatched;
                }
                self.mark_finished(stream_id);
                self.charge(stream_id);
                self.emit_request(stream_id);
                Ok(())
            }
            (WsPhase::Connecting | WsPhase::Refused, WsOutput::Message(_))
            | (WsPhase::Refused, WsOutput::Close { .. }) => self.ws_fault(stream_id),
        }
    }

    /// Charges `bytes` of http's download credit to a websocket message, as
    /// `RESP_BODY` is charged. `false`, with nothing charged, when the credit does
    /// not cover it.
    fn spend_download(&mut self, stream_id: u32, bytes: u32) -> bool {
        let Some(request) = self.requests.get_mut(&stream_id) else {
            return false;
        };
        if bytes > request.download_credit {
            return false;
        }
        request.download_credit -= bytes;
        request.bytes_out += u64::from(bytes);
        true
    }

    /// A websocket frame from a view that the stream cannot take: a fault when
    /// the stream is a websocket, and a recycle of the view otherwise.
    pub(in crate::scheduler) fn ws_violation(
        &mut self,
        key: ViewKey,
        id: u32,
    ) -> Result<(), SchedulerError> {
        let Some(&stream_id) = self.dispatch.get(&(key, id)) else {
            self.dropped += 1;
            return Ok(());
        };
        if self.ws_phase(stream_id).is_some() {
            return self.ws_fault(stream_id);
        }
        self.retire(key, RetireReason::Other(WS_FAULT.to_string()))
    }
}

/// Whether a `WS_ACCEPT`'s headers are ones `http` can write on the `101`: each
/// name is a token and each value has no CR, LF or NUL. The codec already
/// refuses `Upgrade`, `Connection` and `Sec-WebSocket-*` names on both ends.
fn accept_headers_ok(headers: &[(Vec<u8>, Vec<u8>)]) -> bool {
    headers.iter().all(|(name, value)| {
        !name.is_empty()
            && name.iter().all(|&byte| is_token_byte(byte))
            && !value.iter().any(|&byte| matches!(byte, 0 | b'\r' | b'\n'))
    })
}

/// A byte allowed in a header name (RFC 9110 `tchar`).
fn is_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte)
}
