use super::head::{ReqHead, RespHead};
use super::message::Frame;
use super::websocket::{WsMessage, WsOutput};

/// The `Debug` view of a request head, for logs (ARCHITECTURE.md §8.1).
///
/// It prints what the `request` event is allowed to carry and nothing else:
/// the method, the *path* of the target (a query string is never logged), the
/// two addresses, the scheme and port, and the header **names**.
/// `server_name` is the `Host` header's value and header values are never
/// logged, so it is left out along with every value in `headers`.
impl core::fmt::Debug for ReqHead {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ReqHead")
            .field("method", &BytesAsText(&self.method))
            .field("path", &PathOnly(&self.target))
            .field("headers", &HeaderNames(&self.headers))
            .field("remote_addr", &self.remote_addr)
            .field("scheme", &self.scheme)
            .field("server_port", &self.server_port)
            .field("peer_addr", &self.peer_addr)
            .finish_non_exhaustive()
    }
}

/// The `Debug` view of a response head, for logs (ARCHITECTURE.md §8.1).
///
/// Only the status and the header **names**: header values are never logged,
/// and the reason phrase is application text.
impl core::fmt::Debug for RespHead {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("RespHead")
            .field("status", &self.status)
            .field("headers", &HeaderNames(&self.headers))
            .finish_non_exhaustive()
    }
}

/// The `Debug` view of a frame, for logs (ARCHITECTURE.md §8.1).
///
/// Header values and bodies are never printed: a body shows its length, and a
/// head goes through the redacting [`ReqHead`] / [`RespHead`] implementations.
/// Use the accessors when the real bytes are needed.
impl core::fmt::Debug for Frame {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::ReqHead(head) => f.debug_tuple("ReqHead").field(head).finish(),
            Self::ReqBody(body) => f.debug_struct("ReqBody").field("len", &body.len()).finish(),
            Self::ReqEnd => f.write_str("ReqEnd"),
            Self::Cancel => f.write_str("Cancel"),
            Self::RespHead(head) => f.debug_tuple("RespHead").field(head).finish(),
            Self::RespBody(body) => f
                .debug_struct("RespBody")
                .field("len", &body.len())
                .finish(),
            Self::RespEnd => f.write_str("RespEnd"),
            Self::RespAbort { reason } => {
                f.debug_struct("RespAbort").field("reason", reason).finish()
            }
            Self::Done { outcome } => f.debug_tuple("Done").field(outcome).finish(),
            Self::RespEndCost { cost } => {
                f.debug_struct("RespEndCost").field("cost", cost).finish()
            }
            Self::Cost { cpu_ns } => f.debug_struct("Cost").field("cpu_ns", cpu_ns).finish(),
            Self::Ready => f.write_str("Ready"),
            Self::Window { bytes } => f.debug_struct("Window").field("bytes", bytes).finish(),
            Self::Retry { wait_ms } => f.debug_struct("Retry").field("wait_ms", wait_ms).finish(),
            Self::WsConnect { head, subprotocols } => f
                .debug_struct("WsConnect")
                .field("head", head)
                .field("subprotocols", &subprotocols.len())
                .finish(),
            Self::WsAccept { headers, .. } => f
                .debug_struct("WsAccept")
                .field("headers", &HeaderNames(headers))
                .finish_non_exhaustive(),
            Self::WsRecv(message) => f.debug_tuple("WsRecv").field(message).finish(),
            Self::WsPong(data) => f.debug_struct("WsPong").field("len", &data.len()).finish(),
            Self::WsSend(output) => f.debug_tuple("WsSend").field(output).finish(),
            Self::WsDisconnect { code } => {
                f.debug_struct("WsDisconnect").field("code", code).finish()
            }
            Self::WsOpened => f.write_str("WsOpened"),
            Self::Ctl(msg) => f.debug_tuple("Ctl").field(msg).finish(),
        }
    }
}

/// A websocket message prints its kind and length, never its text or bytes.
impl core::fmt::Debug for WsMessage {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Text(text) => f.debug_struct("Text").field("len", &text.len()).finish(),
            Self::Bytes(bytes) => f.debug_struct("Bytes").field("len", &bytes.len()).finish(),
        }
    }
}

/// A close prints its code and reason length; the reason is application text.
impl core::fmt::Debug for WsOutput {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Message(message) => f.debug_tuple("Message").field(message).finish(),
            Self::Close { code, reason } => f
                .debug_struct("Close")
                .field("code", code)
                .field("reason_len", &reason.len())
                .finish(),
            Self::Ping(data) => f.debug_struct("Ping").field("len", &data.len()).finish(),
        }
    }
}

/// Prints a byte string as lossy UTF-8: a method, a path or a header name is
/// useful in a log even when it is not valid UTF-8, and it is never a secret.
struct BytesAsText<'a>(&'a [u8]);

impl core::fmt::Debug for BytesAsText<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{:?}", String::from_utf8_lossy(self.0))
    }
}

/// Prints a request target with its query string and fragment removed: those
/// routinely carry personal data and are never logged (ARCHITECTURE.md §8.1).
struct PathOnly<'a>(&'a [u8]);

impl core::fmt::Debug for PathOnly<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let end = self
            .0
            .iter()
            .position(|byte| *byte == b'?' || *byte == b'#')
            .unwrap_or(self.0.len());
        BytesAsText(&self.0[..end]).fmt(f)
    }
}

/// Prints the names of a header list and none of the values.
struct HeaderNames<'a>(&'a [(Vec<u8>, Vec<u8>)]);

impl core::fmt::Debug for HeaderNames<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let mut list = f.debug_list();
        for (name, _value) in self.0 {
            list.entry(&BytesAsText(name));
        }
        list.finish()
    }
}
