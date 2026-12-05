//! The close machinery of an open websocket (ADR-0018 point 8): the close `http`
//! writes when the view, the client or the idle clock ends the socket, the bounded
//! wait for the client's reply, and the lingering shutdown that lets a close frame
//! reach the client before the TCP connection is reset.
//!
//! A close `http` sends first and a close the client sends first are both settled
//! here, so the socket's code and its `WS_DISCONNECT` never depend on which end
//! spoke first. `1001` (going away) waits longer for the client's reply than any
//! other code, and the wait is fixed, with no knob.

use std::time::Duration;

use blastit_ws::{
    CLOSE_GOING_AWAY, CLOSE_INTERNAL_ERROR, CLOSE_NORMAL, Error as WsError, OP_CLOSE,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::{Instant, timeout};

use super::session::{Done, Session};

/// How long a socket whose view closed waits for the client's close frame, and
/// how long any close frame may take to be written.
pub(super) const CLOSE_WAIT: Duration = Duration::from_secs(2);

/// How long a close that is `1001` (going away) waits for the client's close frame
/// before the TCP connection is shut. A fixed bound, with no knob.
const GOING_AWAY_WAIT: Duration = Duration::from_secs(5);

/// How long the lingering shutdown reads what the client still sends, so the
/// close frame is not lost to a reset.
const LINGER: Duration = Duration::from_millis(500);

/// The close code of a socket the front end ends because the shared buffer
/// budget is full: `1013`, try again later.
const CLOSE_TRY_AGAIN: u16 = 1013;

/// The reason of a `1013` for the buffer budget.
const BUDGET_REASON: &[u8] = b"blastit: buffer full, try again";

/// A close that was written: the socket waits for the client until `deadline`,
/// then ends with `code`. `by_http` is set for the close `http` itself sends when
/// the idle clock runs out, which the client's reply does not change.
#[derive(Debug, Clone, Copy)]
pub(super) struct Closing {
    pub(super) code: u16,
    pub(super) deadline: Instant,
    pub(super) by_http: bool,
}

/// How long a close of `code` waits for the client's close frame: five seconds for
/// `1001`, two for any other code.
pub(super) fn close_wait(code: u16) -> Duration {
    if code == CLOSE_GOING_AWAY {
        GOING_AWAY_WAIT
    } else {
        CLOSE_WAIT
    }
}

/// Shut the write side, then read what the client still sends for at most
/// [`LINGER`], so that a close frame is not lost to a reset.
pub(super) async fn linger<IO>(io: &mut IO)
where
    IO: AsyncRead + AsyncWrite + Unpin,
{
    let _ = io.shutdown().await;
    let mut sink = [0u8; 1024];
    let _ = timeout(LINGER, async {
        while let Ok(read) = io.read(&mut sink).await {
            if read == 0 {
                break;
            }
        }
    })
    .await;
}

impl<IO> Session<'_, IO>
where
    IO: AsyncRead + AsyncWrite + Unpin,
{
    /// The idle clock ran out. A socket already closing ends with its close's
    /// code. An open one is closed `1001` and then waits for the client's close
    /// frame until [`GOING_AWAY_WAIT`]: `None` keeps the socket open for that wait.
    pub(super) async fn timed_out(&mut self) -> Option<Done> {
        if let Some(closing) = self.closing {
            return Some(Done::Disconnect(closing.code));
        }
        if !self.send_close(CLOSE_GOING_AWAY, b"idle timeout").await {
            return Some(Done::Disconnect(CLOSE_GOING_AWAY));
        }
        self.closing = Some(Closing {
            code: CLOSE_GOING_AWAY,
            deadline: Instant::now() + GOING_AWAY_WAIT,
            by_http: true,
        });
        None
    }

    /// A close frame, unless one has already gone out. Bounded by [`CLOSE_WAIT`]:
    /// a client that stopped reading must not hold a close for a whole idle period.
    /// `false` when the close did not reach the client.
    pub(super) async fn send_close(&mut self, code: u16, reason: &[u8]) -> bool {
        if self.closing.is_some() {
            return true;
        }
        let mut payload = code.to_be_bytes().to_vec();
        payload.extend_from_slice(reason);
        self.write_frame(OP_CLOSE, &payload, CLOSE_WAIT).await
    }

    /// The client's close: echoed unless a close is already out, and the
    /// `WS_DISCONNECT` carries its code (`1000` for a close with none). A close
    /// `http` sent itself keeps its own code.
    pub(super) async fn client_closed(&mut self, code: Option<u16>) -> Done {
        if let Some(Closing {
            code: ours,
            by_http: true,
            ..
        }) = self.closing
        {
            return Done::Disconnect(ours);
        }
        if self.closing.is_none() {
            let payload = code.map_or_else(Vec::new, |code| code.to_be_bytes().to_vec());
            let _ = self.write_frame(OP_CLOSE, &payload, CLOSE_WAIT).await;
        }
        Done::Disconnect(code.unwrap_or(CLOSE_NORMAL))
    }

    /// The client broke the framing: close with the decoder's code and reason,
    /// then tell the view the same code.
    pub(super) async fn refused(&mut self, error: WsError) -> Done {
        let code = error.code();
        self.send_close(code, error.text().as_bytes()).await;
        Done::Disconnect(code)
    }

    /// The scheduler ended the stream without a close: say so, and go.
    pub(super) async fn scheduler_gone(&mut self) -> Done {
        self.send_close(CLOSE_INTERNAL_ERROR, b"server error").await;
        Done::Gone
    }

    /// The shared buffer budget cannot hold what this socket keeps: close `1013`.
    pub(super) async fn budget_full(&mut self) -> Done {
        self.send_close(CLOSE_TRY_AGAIN, BUDGET_REASON).await;
        Done::Disconnect(CLOSE_TRY_AGAIN)
    }
}
