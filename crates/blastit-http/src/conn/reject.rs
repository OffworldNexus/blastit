//! Refusals: the `http.rejected` event and the status line that answers it.

use blastit_events::{Component, Event, EventKind, HttpRejected, RejectReason};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};

use super::Conn;
use crate::Emit;
use crate::head::{Reject, RequestHead};
use crate::response;

impl<IO> Conn<'_, IO>
where
    IO: AsyncRead + AsyncWrite + Unpin,
{
    /// Emit `http.rejected` and answer with a status line and no body.
    pub(super) async fn reject(&mut self, reject: Reject) {
        // `remote_addr` is the address alone (CGI): a rejection with no
        // resolved client — a head that never parsed — still names the peer,
        // and names it without its port.
        let remote = reject
            .remote_addr
            .clone()
            .unwrap_or_else(|| blastit_frame::peer_address(&self.peer));
        emit_rejected(self.emit, &remote, reject.status, reject.reason);
        let _ = self
            .io
            .write_all(&response::simple_with(reject.status, reject.headers))
            .await;
    }

    /// Emit `http.rejected` for `remote`, then write the refusal.
    pub(super) async fn refuse(&mut self, remote: &str, status: u16, reason: RejectReason) {
        emit_rejected(self.emit, remote, status, reason);
        let _ = self.io.write_all(&response::simple(status)).await;
    }

    /// [`Conn::refuse`] with a `Retry-After` of `after` seconds: the client is
    /// asked to come back, because the refusal is the front end's own capacity.
    pub(super) async fn refuse_retry(
        &mut self,
        remote: &str,
        status: u16,
        reason: RejectReason,
        after: u32,
    ) {
        emit_rejected(self.emit, remote, status, reason);
        let _ = self
            .io
            .write_all(&response::simple_retry(status, after))
            .await;
    }
}

/// Publish one `http.rejected` event (§8.1).
///
/// The event carries the address, the status and a fixed label. It never
/// carries a header value, a query string or a body byte, because none of them
/// are arguments here.
pub(crate) fn emit_rejected(emit: &Emit, remote_addr: &str, status: u16, reason: RejectReason) {
    let kind = EventKind::HttpRejected(HttpRejected::new(remote_addr, status, reason));
    (emit)(Event::now(Component::Http, kind));
}

/// A head that is too large to even parse.
pub(super) fn too_large() -> Reject {
    Reject {
        status: 431,
        reason: RejectReason::HeaderTooLarge,
        remote_addr: None,
        headers: &[],
    }
}

/// A refusal of a body, naming the client the request came from.
pub(super) fn refuse_body(head: &RequestHead, status: u16, reason: RejectReason) -> Reject {
    Reject {
        status,
        reason,
        remote_addr: Some(head.remote_addr.clone()),
        headers: &[],
    }
}
