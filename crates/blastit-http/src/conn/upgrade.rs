//! A websocket upgrade from the client's side: `WS_CONNECT`, the scheduler's
//! answer, the `101`, and the socket after it (ADR-0018 point 8).
//!
//! Until the view accepts, the answer decides. A `RESP_HEAD` is the view's own
//! refusal, and it is relayed as an ordinary response: a `403` the view writes
//! goes to the client exactly as any other `403` would. A `WS_SEND` close before
//! the accept is refused with `403` by `http`. A view that sends anything else,
//! or nothing because the scheduler went away, is a `502`.
//!
//! Bytes that arrive before the `101` are not the client's to send: the upgrade
//! is refused with `400`, so nothing can ride in on the handshake.

use blastit_events::RejectReason;
use blastit_frame::{Frame, ReqHead, WsOutput};
use blastit_ws::CLOSE_INTERNAL_ERROR;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::timeout;

use super::Conn;
use super::relay::Relay;
use crate::chan::Stream;
use crate::error::HttpError;
use crate::head::RequestHead;
use crate::response;
use crate::ws::{Handshake, run_session, switching_protocols};

/// What the scheduler, or the client, said before the upgrade was accepted.
enum Waited {
    /// The scheduler's frame.
    Frame(Frame),
    /// The client sent bytes before its `101`.
    EarlyData,
    /// The scheduler or the client is gone.
    Gone,
}

impl<IO> Conn<'_, IO>
where
    IO: AsyncRead + AsyncWrite + Unpin,
{
    /// Serve one upgrade request, and then its socket.
    ///
    /// Returns whether the connection may carry another request. A websocket
    /// never does: the socket is the connection's whole life from here.
    pub(super) async fn serve_upgrade(
        &mut self,
        head: RequestHead,
        handshake: Handshake,
    ) -> Result<bool, HttpError> {
        // Bytes after the head are the client speaking before its `101`.
        if self.buf.len() > self.pos {
            self.refuse(&head.remote_addr, 400, early_data()).await;
            return Ok(false);
        }
        let Some(mut stream) = self.chan.open() else {
            self.refuse(
                &head.remote_addr,
                503,
                RejectReason::Other("stream_ids_exhausted".into()),
            )
            .await;
            return Ok(false);
        };
        let connect = Frame::WsConnect {
            head: upgrade_head(&head, self.cfg.server_port),
            subprotocols: handshake.subprotocols.clone(),
        };
        if self
            .cfg
            .frame_limits
            .encoded_len(&connect, stream.id())
            .is_err()
        {
            self.refuse(&head.remote_addr, 431, RejectReason::HeaderTooLarge)
                .await;
            return Ok(false);
        }
        if stream.send_frame(connect).await.is_err() {
            let _ = self.io.write_all(&response::simple(502)).await;
            return Ok(false);
        }

        let answer = match self.wait_answer(&mut stream).await {
            Waited::Frame(frame) => frame,
            Waited::EarlyData => {
                self.refuse(&head.remote_addr, 400, early_data()).await;
                let _ = stream.send_cancel().await;
                return Ok(false);
            }
            Waited::Gone => {
                let _ = stream.send_cancel().await;
                return Ok(false);
            }
        };
        // A refusal's head is released by the relay that writes it; every other
        // frame is off the connection's hands as soon as it is read.
        if !matches!(answer, Frame::RespHead(_)) {
            stream.release(&answer);
        }
        match answer {
            Frame::RespHead(head_frame) => {
                // The view's own refusal, a `403` or any other: relayed as is.
                stream.unread(Frame::RespHead(head_frame));
                self.relay_refusal(&mut stream, &head).await
            }
            Frame::WsSend(WsOutput::Close { .. }) => {
                let _ = self.io.write_all(&response::simple(403)).await;
                Ok(false)
            }
            Frame::WsAccept {
                subprotocol,
                headers,
            } => {
                self.accepted(&mut stream, &head, &handshake, subprotocol, headers)
                    .await
            }
            _ => {
                let _ = self.io.write_all(&response::simple(502)).await;
                let _ = stream.send_cancel().await;
                Ok(false)
            }
        }
    }

    /// The first thing the scheduler sends before the upgrade is accepted, or
    /// that the client sends first.
    async fn wait_answer(&mut self, stream: &mut Stream) -> Waited {
        let mut scratch = [0u8; 1];
        tokio::select! {
            frame = stream.recv() => match frame {
                Ok(Some(frame)) => Waited::Frame(frame),
                _ => Waited::Gone,
            },
            read = self.io.read(&mut scratch) => match read {
                Ok(read) if read > 0 => Waited::EarlyData,
                _ => Waited::Gone,
            },
        }
    }

    /// Relay a refused upgrade's response as an ordinary one.
    async fn relay_refusal(
        &mut self,
        stream: &mut Stream,
        head: &RequestHead,
    ) -> Result<bool, HttpError> {
        match self.relay(stream, head, false).await? {
            Relay::KeepAlive => Ok(true),
            Relay::Close => Ok(false),
            Relay::Abort => {
                let _ = stream.send_cancel().await;
                Ok(false)
            }
        }
    }

    /// Write the `101` and run the socket.
    ///
    /// The scheduler accepted before this runs, so if `http` cannot write the
    /// view's accept, the socket is failed with `WS_DISCONNECT 1011`, never with a
    /// cancel: the scheduler already holds the stream open.
    async fn accepted(
        &mut self,
        stream: &mut Stream,
        head: &RequestHead,
        handshake: &Handshake,
        subprotocol: String,
        headers: Vec<(Vec<u8>, Vec<u8>)>,
    ) -> Result<bool, HttpError> {
        let offered = subprotocol.is_empty() || handshake.subprotocols.contains(&subprotocol);
        let wire = if offered {
            switching_protocols(&handshake.accept, &subprotocol, &headers)
        } else {
            None
        };
        let Some(wire) = wire else {
            let _ = stream
                .send_frame(Frame::WsDisconnect {
                    code: CLOSE_INTERNAL_ERROR,
                })
                .await;
            super::emit_rejected(
                self.emit,
                &head.remote_addr,
                502,
                RejectReason::Other("websocket_accept_invalid".into()),
            );
            let _ = self.io.write_all(&response::simple(502)).await;
            return Ok(false);
        };
        // A client that never reads its `101` is the client's problem for one
        // keepalive period, not for ever.
        let written = timeout(self.cfg.keepalive_timeout, self.write_client(stream, &wire))
            .await
            .unwrap_or(false);
        if !written {
            // The view accepted, so the scheduler holds the socket open and must
            // hear that it failed: the `101` never reached the client, so the
            // socket is closed `1011` (ADR-0018 point 8).
            let _ = stream
                .send_frame(Frame::WsDisconnect {
                    code: CLOSE_INTERNAL_ERROR,
                })
                .await;
            return Ok(false);
        }
        // The client has its `101`: the scheduler may now log the socket as open
        // (ADR-0018 point 8). Sent only on a write that succeeded.
        let _ = stream.send_frame(Frame::WsOpened).await;
        let budget = self.budget.reservation();
        run_session(&mut self.io, stream, self.cfg, budget).await;
        Ok(false)
    }
}

/// The refusal of bytes the client sent before its `101`.
fn early_data() -> RejectReason {
    RejectReason::Other("websocket_early_data".into())
}

/// The `REQ_HEAD` an upgrade is forwarded with: the request's own headers, minus
/// `Sec-WebSocket-Extensions` (permessage-deflate is never negotiated), with
/// `Upgrade` and `Connection` put back, since the view reads them as the client
/// sent them.
fn upgrade_head(head: &RequestHead, server_port: u16) -> ReqHead {
    let mut headers: Vec<(Vec<u8>, Vec<u8>)> = head
        .headers
        .iter()
        .filter(|(name, _)| !name.eq_ignore_ascii_case(b"sec-websocket-extensions"))
        .cloned()
        .collect();
    headers.push((b"Upgrade".to_vec(), b"websocket".to_vec()));
    headers.push((b"Connection".to_vec(), b"Upgrade".to_vec()));
    ReqHead {
        method: head.method.clone(),
        target: head.target.clone(),
        headers,
        remote_addr: head.remote_addr.clone(),
        scheme: head.scheme,
        server_name: head.server_name.clone(),
        server_port,
        peer_addr: head.peer_addr.clone(),
    }
}
