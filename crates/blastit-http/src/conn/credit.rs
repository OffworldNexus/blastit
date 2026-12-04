//! The request-body credit of one upload, and the wait for more of it.

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::Instant;

use super::Conn;
use crate::chan::{Stream, UploadWait};

/// What ended a wait for more request-body credit.
pub(super) enum CreditWait {
    /// A `WINDOW` arrived; there may be credit to spend now.
    Granted,
    /// `body_timeout` ran out while waiting.
    Expired,
    /// The scheduler answered while the upload was still in progress.
    Responded,
    /// No credit can arrive any more: the stream failed, or the channel did.
    ChannelClosed,
}

/// The request-body credit of the stream in flight.
///
/// Bodies start with `INITIAL_WINDOW` bytes and may not be sent faster than the
/// scheduler grants more: a slow app slows its own client down, and nothing
/// else.
pub(super) struct Credit {
    /// Total credit granted so far, as the channel last reported it.
    granted: u64,
    /// Body bytes already sent on this stream.
    sent: u64,
}

impl Credit {
    /// The credit a fresh stream starts with.
    pub(super) fn new(stream: &Stream) -> Self {
        Self {
            granted: stream.credit(),
            sent: 0,
        }
    }

    /// Body bytes that may still be sent.
    pub(super) fn available(&self) -> u64 {
        self.granted.saturating_sub(self.sent)
    }

    /// Remember that `bytes` were sent.
    pub(super) fn spend(&mut self, bytes: u64) {
        self.sent = self.sent.saturating_add(bytes);
    }

    /// Take the channel's latest grant into account.
    pub(super) fn refresh(&mut self, stream: &Stream) {
        self.granted = stream.credit();
    }
}

impl<IO> Conn<'_, IO>
where
    IO: AsyncRead + AsyncWrite + Unpin,
{
    /// Wait for request-body credit, bounded by `body_timeout` and by the
    /// channel itself.
    ///
    /// The per-read idle bound deliberately does not apply: while waiting, the
    /// client is not supposed to be sending anything, so going quiet says
    /// nothing about whether it is still there.
    pub(super) async fn wait_for_credit(
        &mut self,
        stream: &mut Stream,
        deadline: Instant,
        credit: &mut Credit,
    ) -> CreditWait {
        let chan = self.chan;
        tokio::select! {
            wait = stream.wait_upload() => {
                match wait {
                    UploadWait::Credit => {
                        credit.refresh(stream);
                        CreditWait::Granted
                    }
                    // The scheduler answered from the head while the upload was
                    // still waiting for credit: relay that answer instead of
                    // waiting for a window that will never come (`R13`).
                    UploadWait::Response => CreditWait::Responded,
                    UploadWait::Closed => CreditWait::ChannelClosed,
                }
            }
            () = tokio::time::sleep_until(deadline) => CreditWait::Expired,
            () = chan.closed() => CreditWait::ChannelClosed,
        }
    }
}
