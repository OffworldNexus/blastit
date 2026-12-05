//! The client's upgrade request, checked against RFC 6455 §4.2.1, and the `101`
//! that accepts it.
//!
//! Every refusal here happens before `WS_CONNECT` is sent: a subprotocol the
//! scheduler cannot decode is a fatal fault there, so nothing malformed gets
//! that far. The rules a view's accept headers must meet live in `blastit-frame`
//! (`accept_headers_valid`), which the scheduler and the codec also use.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use blastit_events::RejectReason;
use ring::digest::{SHA1_FOR_LEGACY_USE_ONLY, digest};

use crate::head::{Reject, Version};
use crate::headers;

/// The GUID RFC 6455 §1.3 appends to the client's key before hashing it.
const ACCEPT_GUID: &[u8] = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// The `426` headers: the one version this front end speaks (RFC 6455 §4.4).
const VERSION_HEADERS: &[(&str, &str)] = &[("Sec-WebSocket-Version", "13")];

/// Which kind of `Upgrade` a request asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Upgrade {
    /// No `Upgrade` header.
    None,
    /// Only `websocket`, in one or more header lines.
    WebSocket,
    /// Anything else (`h2c`, an empty value): refused with `501`.
    Other,
}

/// A validated upgrade request: what the scheduler is told, and what the `101`
/// answers with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Handshake {
    /// The subprotocols the client offered, in the order it listed them.
    pub(crate) subprotocols: Vec<String>,
    /// `Sec-WebSocket-Accept`: base64 of SHA-1 over the key and [`ACCEPT_GUID`].
    pub(crate) accept: String,
}

/// Which kind of `Upgrade` the request carries.
pub(crate) fn upgrade_kind(raw: &[(Vec<u8>, Vec<u8>)]) -> Upgrade {
    if headers::values(raw, "upgrade").next().is_none() {
        return Upgrade::None;
    }
    let mut any = false;
    for token in headers::tokens(raw, "upgrade") {
        if !token.eq_ignore_ascii_case(b"websocket") {
            return Upgrade::Other;
        }
        any = true;
    }
    if any {
        Upgrade::WebSocket
    } else {
        Upgrade::Other
    }
}

/// Check an upgrade request against RFC 6455 §4.2.1.
///
/// # Errors
///
/// A `426` when the version is a value other than 13, and a `400` for every
/// other defect.
pub(crate) fn check(
    raw: &[(Vec<u8>, Vec<u8>)],
    method: &[u8],
    version: Version,
) -> Result<Handshake, Reject> {
    if method != b"GET" {
        return Err(bad("invalid_websocket_method"));
    }
    if version != Version::Http11 {
        return Err(bad("websocket_http_version"));
    }
    if headers::values(raw, "upgrade").count() > 1 {
        return Err(bad("duplicate_upgrade"));
    }
    if headers::tokens(raw, "upgrade").count() != 1 {
        return Err(bad("invalid_upgrade"));
    }
    if !headers::has_token(raw, "connection", "upgrade") {
        return Err(bad("websocket_connection"));
    }
    // The upgrade carries no body, and a framing header would make one.
    if headers::values(raw, "transfer-encoding").next().is_some()
        || headers::values(raw, "content-length").next().is_some()
    {
        return Err(bad("websocket_body_not_allowed"));
    }
    check_version(raw)?;
    let key = single_key(raw)?;
    if !STANDARD.decode(key).is_ok_and(|bytes| bytes.len() == 16) {
        return Err(bad("invalid_websocket_key"));
    }
    Ok(Handshake {
        subprotocols: subprotocols(raw)?,
        accept: accept_of(key),
    })
}

/// The `101` that accepts the upgrade, with the view's own headers.
///
/// `None` when the view's answer cannot be written: a subprotocol that is not a
/// token, or headers that `accept_headers_valid` refuses. The caller then fails
/// the socket with `WS_DISCONNECT 1011`, since the scheduler has already accepted.
pub(crate) fn switching_protocols(
    accept: &str,
    subprotocol: &str,
    headers: &[(Vec<u8>, Vec<u8>)],
) -> Option<Vec<u8>> {
    if !subprotocol.is_empty() && !blastit_frame::is_token(subprotocol.as_bytes()) {
        return None;
    }
    if !blastit_frame::accept_headers_valid(headers) {
        return None;
    }
    let mut out = b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ".to_vec();
    out.extend_from_slice(accept.as_bytes());
    out.extend_from_slice(b"\r\n");
    if !subprotocol.is_empty() {
        out.extend_from_slice(b"Sec-WebSocket-Protocol: ");
        out.extend_from_slice(subprotocol.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    for (name, value) in headers {
        out.extend_from_slice(name);
        out.extend_from_slice(b": ");
        out.extend_from_slice(value);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"\r\n");
    Some(out)
}

/// Exactly one `Sec-WebSocket-Version`, and it is 13.
fn check_version(raw: &[(Vec<u8>, Vec<u8>)]) -> Result<(), Reject> {
    let values: Vec<&[u8]> = headers::values(raw, "sec-websocket-version").collect();
    match values.as_slice() {
        [] => Err(bad("missing_websocket_version")),
        [value] if headers::trim(value) == b"13" => Ok(()),
        [_] => Err(Reject {
            status: 426,
            reason: RejectReason::Other("websocket_version_unsupported".into()),
            remote_addr: None,
            headers: VERSION_HEADERS,
        }),
        _ => Err(bad("duplicate_websocket_version")),
    }
}

/// The one `Sec-WebSocket-Key`, trimmed.
fn single_key(raw: &[(Vec<u8>, Vec<u8>)]) -> Result<&[u8], Reject> {
    let values: Vec<&[u8]> = headers::values(raw, "sec-websocket-key").collect();
    match values.as_slice() {
        [] => Err(bad("missing_websocket_key")),
        [value] => Ok(headers::trim(value)),
        _ => Err(bad("duplicate_websocket_key")),
    }
}

/// The subprotocols offered: each a token, in the order the client listed them.
fn subprotocols(raw: &[(Vec<u8>, Vec<u8>)]) -> Result<Vec<String>, Reject> {
    let mut out = Vec::new();
    for token in headers::tokens(raw, "sec-websocket-protocol") {
        if !blastit_frame::is_token(token) {
            return Err(bad("websocket_subprotocol"));
        }
        let name = std::str::from_utf8(token).map_err(|_| bad("websocket_subprotocol"))?;
        out.push(name.to_string());
    }
    Ok(out)
}

/// `Sec-WebSocket-Accept` for a key (RFC 6455 §4.2.2).
fn accept_of(key: &[u8]) -> String {
    let mut input = Vec::with_capacity(key.len() + ACCEPT_GUID.len());
    input.extend_from_slice(key);
    input.extend_from_slice(ACCEPT_GUID);
    STANDARD.encode(digest(&SHA1_FOR_LEGACY_USE_ONLY, &input))
}

/// A `400` naming the defect, for the event.
fn bad(reason: &str) -> Reject {
    Reject {
        status: 400,
        reason: RejectReason::Other(reason.into()),
        remote_addr: None,
        headers: &[],
    }
}
