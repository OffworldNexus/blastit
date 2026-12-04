//! Head-only body planning: decides how a request body is handled before any
//! body frame is read.

use crate::mime;
use crate::policy::{BodyCodec, IngressPolicy};
use crate::reject::IngressReject;

/// What the scheduler does with a request body, decided from the head alone.
///
/// Computed by [`plan_body`] **before** any body frame is read, so a `raw`
/// upload never allocates a scheduler buffer (`R16`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyPlan {
    /// `BodyCodec::Raw`: dispatch on the head and stream the frames through
    /// the `1 MiB` credit windows (`0` B scheduler buffer).
    StreamPassthrough,
    /// `None` / `BodyCodec::None` with no positive `Content-Length`: allow a
    /// zero-byte body (`ReqEnd`), and answer `413` on any `ReqBody` byte.
    AllowEmptyOnly,
    /// `BodyCodec::Json` or `BodyCodec::Form`: buffer up to
    /// `BLASTIT_MAX_BODY_BYTES`, then call [`transcode_buffered`](crate::transcode_buffered).
    Buffer {
        /// The codec that will read the buffered bytes.
        codec: BodyCodec,
    },
}

/// Decides, from the request head alone, how the body must be handled.
///
/// See [`BodyPlan`] for the three outcomes. The rules, in order:
///
/// 1. [`BodyCodec::Raw`] always streams ([`BodyPlan::StreamPassthrough`]),
///    whatever the method, length or encoding: the route asked for the bytes.
/// 2. A `json`/`form` route with a non-identity `Content-Encoding` is a `400`.
/// 3. A route with no ingress, [`BodyCodec::None`], or a bodyless-safe method
///    (`GET`, `HEAD`, `OPTIONS`) allows only an empty body: a positive
///    `Content-Length` is a `413`. A chunked body (`content_length` `None`)
///    becomes [`BodyPlan::AllowEmptyOnly`], and the scheduler answers `413` on
///    the first non-empty frame.
/// 4. A `json`/`form` route must carry its codec's `Content-Type` and a UTF-8
///    charset, or the head is a `400` before a byte is buffered.
///
/// `DELETE` is not bodyless-safe: a `DELETE` with bytes follows the `POST`
/// codec rules. A `DELETE` whose `Content-Length` is exactly zero never reaches
/// a codec, so it is [`BodyPlan::AllowEmptyOnly`] whatever its `Content-Type`.
pub fn plan_body(
    method: &str,
    policy: Option<IngressPolicy>,
    content_type: Option<&str>,
    content_encoding: Option<&str>,
    content_length: Option<u64>,
) -> Result<BodyPlan, IngressReject> {
    let codec = policy.map_or(BodyCodec::None, |policy| policy.body);
    if codec == BodyCodec::Raw {
        return Ok(BodyPlan::StreamPassthrough);
    }
    if matches!(codec, BodyCodec::Json | BodyCodec::Form)
        && let Some(encoding) = content_encoding
        && !is_identity(encoding)
    {
        return Err(IngressReject::ContentEncodingNotSupported {
            observed: mime::cap(encoding),
        });
    }
    if codec == BodyCodec::None || is_bodyless_safe(method) {
        return match content_length {
            Some(length) if length > 0 => Err(IngressReject::BodyNotAllowed),
            _ => Ok(BodyPlan::AllowEmptyOnly),
        };
    }
    if content_length == Some(0) && method.eq_ignore_ascii_case("DELETE") {
        // A `DELETE` with no body never reaches the codec, so its headers are
        // irrelevant (§4.2 A row 1).
        return Ok(BodyPlan::AllowEmptyOnly);
    }
    let (essence, charset) = mime::parse(content_type);
    check_charset(charset.as_deref())?;
    match codec {
        BodyCodec::Json if !mime::is_json_essence(&essence) => {
            Err(IngressReject::ContentTypeMismatch {
                expected: mime::JSON_ESSENCE,
                observed: essence,
            })
        }
        BodyCodec::Form if !mime::is_form_essence(&essence) => {
            Err(IngressReject::ContentTypeMismatch {
                expected: mime::FORM_ESSENCE,
                observed: essence,
            })
        }
        _ => Ok(BodyPlan::Buffer { codec }),
    }
}

/// Rejects a charset that is present and is not UTF-8.
pub(crate) fn check_charset(charset: Option<&str>) -> Result<(), IngressReject> {
    if mime::is_utf8_charset(charset) {
        Ok(())
    } else {
        Err(IngressReject::CharsetNotUtf8 {
            observed: mime::cap(charset.unwrap_or_default()),
        })
    }
}

/// Whether the method may never carry a request body.
pub(crate) fn is_bodyless_safe(method: &str) -> bool {
    ["GET", "HEAD", "OPTIONS"]
        .iter()
        .any(|safe| method.eq_ignore_ascii_case(safe))
}

/// Whether a `Content-Encoding` value encodes nothing.
fn is_identity(encoding: &str) -> bool {
    encoding
        .split(',')
        .map(str::trim)
        .all(|token| token.is_empty() || token.eq_ignore_ascii_case("identity"))
}
