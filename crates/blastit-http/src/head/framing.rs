//! Framing and connection options: how the request's body is delimited, whether
//! it expects `100 Continue`, whether the connection stays open, and whether it
//! is a websocket upgrade (ADR-0018 point 8). Every refusal of a request's
//! framing is decided here.

use blastit_events::RejectReason;

use super::{BodyFraming, Reject, Version};
use crate::config::HttpConfig;
use crate::headers;
use crate::headers::LengthError;
use crate::ws::{self, Handshake};

/// What a request's framing and connection options come to.
pub(super) struct Framing {
    pub(super) body: BodyFraming,
    pub(super) expect_continue: bool,
    pub(super) keep_alive: bool,
    pub(super) websocket: Option<Handshake>,
}

/// Decide the framing and the connection options, or refuse the request.
pub(super) fn classify(
    raw: &[(Vec<u8>, Vec<u8>)],
    method: &[u8],
    version: Version,
    cfg: &HttpConfig,
) -> Result<Framing, Reject> {
    // A websocket handshake is terminated here (RFC 6455 §4.2.1). Any other
    // `Upgrade` (`h2c` and the like) is a protocol change the front end does not
    // implement, and it never speaks anything but HTTP/1.1.
    let websocket = match ws::upgrade_kind(raw) {
        ws::Upgrade::None => None,
        ws::Upgrade::WebSocket => Some(ws::check(raw, method, version)?),
        ws::Upgrade::Other => return Err(Reject::new(501, RejectReason::UpgradeUnsupported)),
    };

    // `Host` is what the app is told about the request, and WSGI has one place
    // for it. RFC 9112 wants exactly one, and an HTTP/1.1 request without one
    // has no authority at all to report.
    let hosts: Vec<&[u8]> = headers::values(raw, "host").collect();
    if hosts.len() > 1 {
        return Err(Reject::new(
            400,
            RejectReason::Other("duplicate_host".into()),
        ));
    }
    if version == Version::Http11 {
        match hosts.first() {
            Some(host) if valid_host(headers::trim(host)) => {}
            Some(_) => {
                return Err(Reject::new(400, RejectReason::Other("invalid_host".into())));
            }
            None => {
                return Err(Reject::new(400, RejectReason::Other("missing_host".into())));
            }
        }
    }

    // An upgrade has no body: `ws::check` refused any framing header on it.
    if websocket.is_some() {
        return Ok(Framing {
            body: BodyFraming::None,
            expect_continue: false,
            keep_alive: false,
            websocket,
        });
    }

    let has_transfer_encoding = headers::values(raw, "transfer-encoding").next().is_some();
    let has_content_length = headers::values(raw, "content-length").next().is_some();
    // HTTP/1.0 has no chunked encoding: a `Transfer-Encoding` on one is either
    // a mistake or an attempt to smuggle a second framing past us.
    if has_transfer_encoding && version == Version::Http10 {
        return Err(Reject::new(
            400,
            RejectReason::Other("transfer_encoding_on_http_1_0".into()),
        ));
    }
    let body = if has_transfer_encoding {
        // Request smuggling starts here: two framings, two possible readings.
        if has_content_length {
            return Err(Reject::new(
                400,
                RejectReason::Other("content_length_conflict".into()),
            ));
        }
        let chunked = headers::tokens(raw, "transfer-encoding")
            .map(|token| token.to_ascii_lowercase())
            .collect::<Vec<_>>();
        if chunked != [b"chunked".to_vec()] {
            return Err(Reject::new(
                501,
                RejectReason::Other("transfer_encoding_unsupported".into()),
            ));
        }
        BodyFraming::Chunked
    } else {
        match headers::content_length(raw) {
            Ok(None) => BodyFraming::None,
            Ok(Some(len)) if len > cfg.max_body_bytes => {
                return Err(Reject::new(413, RejectReason::BodyTooLarge));
            }
            Ok(Some(len)) => BodyFraming::ContentLength(len),
            Err(LengthError::Duplicate) => {
                return Err(Reject::new(
                    400,
                    RejectReason::Other("duplicate_content_length".into()),
                ));
            }
            Err(LengthError::Invalid) => {
                return Err(Reject::new(
                    400,
                    RejectReason::Other("invalid_content_length".into()),
                ));
            }
        }
    };

    let mut expect_continue = false;
    for value in headers::values(raw, "expect") {
        if headers::trim(value).eq_ignore_ascii_case(b"100-continue") {
            expect_continue = true;
        } else {
            return Err(Reject::new(
                417,
                RejectReason::Other("expect_unsupported".into()),
            ));
        }
    }

    let keep_alive = if headers::has_token(raw, "connection", "close") {
        false
    } else if headers::has_token(raw, "connection", "keep-alive") {
        true
    } else {
        version.keep_alive_default()
    };

    Ok(Framing {
        body,
        expect_continue,
        keep_alive,
        websocket: None,
    })
}

/// Whether a `Host` value is one this front end will report as `server_name`.
///
/// It must not be empty, and it must not contain anything that would change how
/// the field is read: whitespace, a comma (which would make it a list) or a
/// delimiter that belongs to a request target rather than a host.
fn valid_host(host: &[u8]) -> bool {
    !host.is_empty()
        && host.iter().all(|byte| {
            !byte.is_ascii_whitespace()
                && !byte.is_ascii_control()
                && !matches!(byte, b',' | b'/' | b'\\' | b'@' | b'?' | b'#')
        })
}
