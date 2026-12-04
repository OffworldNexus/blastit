//! Canonical re-encoding of a buffered `json` or `form` body.

use crate::plan::{check_charset, is_bodyless_safe};
use crate::policy::BodyCodec;
use crate::reject::IngressReject;
use crate::{form, json, mime};

/// The canonical body a view receives, plus the one `Content-Type` to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscodedBody {
    /// The re-encoded body bytes.
    pub bytes: Vec<u8>,
    /// The canonical `Content-Type` for these bytes, or `None` for an empty
    /// body that carries no type.
    pub content_type: Option<&'static str>,
}

/// Decodes, validates and canonically re-encodes a buffered `json`/`form` body.
///
/// A bodyless-safe method (`GET`, `HEAD`, `OPTIONS`) or a `DELETE` with zero
/// bytes is `Ok` with an empty body and no `Content-Type`. Any other zero-byte
/// body is `Ok` for [`BodyCodec::Form`] (an empty form is a valid form) and a
/// `400` for [`BodyCodec::Json`]. [`BodyCodec::None`] with bytes, and a
/// bodyless-safe method with bytes, are the `413` of [`IngressReject::BodyNotAllowed`].
/// [`BodyCodec::Raw`] is never transcoded by the scheduler; it is returned
/// unchanged here so a caller cannot accidentally validate it twice.
pub fn transcode_buffered(
    codec: BodyCodec,
    method: &str,
    content_type: Option<&str>,
    raw: &[u8],
) -> Result<TranscodedBody, IngressReject> {
    match codec {
        BodyCodec::Raw => Ok(TranscodedBody {
            bytes: raw.to_vec(),
            content_type: None,
        }),
        BodyCodec::None => {
            if raw.is_empty() {
                Ok(empty_body())
            } else {
                Err(IngressReject::BodyNotAllowed)
            }
        }
        BodyCodec::Json | BodyCodec::Form => {
            let bodyless = is_bodyless_safe(method);
            if raw.is_empty() && (bodyless || method.eq_ignore_ascii_case("DELETE")) {
                return Ok(empty_body());
            }
            if bodyless {
                return Err(IngressReject::BodyNotAllowed);
            }
            if codec == BodyCodec::Json {
                transcode_json(content_type, raw)
            } else {
                transcode_form(content_type, raw)
            }
        }
    }
}

/// Decodes one JSON body and re-emits it canonically.
fn transcode_json(content_type: Option<&str>, raw: &[u8]) -> Result<TranscodedBody, IngressReject> {
    let (essence, charset) = mime::parse(content_type);
    check_charset(charset.as_deref())?;
    if !mime::is_json_essence(&essence) {
        return Err(IngressReject::ContentTypeMismatch {
            expected: mime::JSON_ESSENCE,
            observed: essence,
        });
    }
    if raw.is_empty() {
        return Err(IngressReject::EmptyJsonBody);
    }
    let value = json::parse(raw)?;
    let mut bytes = Vec::new();
    json::emit(&value, &mut bytes);
    Ok(TranscodedBody {
        bytes,
        content_type: Some(mime::JSON_ESSENCE),
    })
}

/// Validates one form body and re-encodes it canonically.
fn transcode_form(content_type: Option<&str>, raw: &[u8]) -> Result<TranscodedBody, IngressReject> {
    let (essence, charset) = mime::parse(content_type);
    check_charset(charset.as_deref())?;
    if !mime::is_form_essence(&essence) {
        return Err(IngressReject::ContentTypeMismatch {
            expected: mime::FORM_ESSENCE,
            observed: essence,
        });
    }
    let pairs = form::decode(raw)?;
    Ok(TranscodedBody {
        bytes: form::encode(&pairs).into_bytes(),
        content_type: Some(mime::FORM_ESSENCE),
    })
}

/// The body a view receives when there is nothing to send.
fn empty_body() -> TranscodedBody {
    TranscodedBody {
        bytes: Vec::new(),
        content_type: None,
    }
}
