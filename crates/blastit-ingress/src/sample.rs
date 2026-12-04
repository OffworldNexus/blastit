//! Body samples for `blastit check`: a probe keeps the MIME essence and three
//! booleans, never the body bytes, and turns observations into codec suggestions.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::MAX_CHECK_SAMPLE_BYTES;
use crate::policy::BodyCodec;
use crate::{form, json, mime};

/// One observed request body, as `blastit check` records it.
///
/// The sample never carries body bytes: only the MIME essence, whether the
/// body was too long to probe, and whether it validated as JSON or as a form.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BodySample {
    /// The lowercase essence (`"application/json"`, `"multipart/form-data"`,
    /// `"none"`), at most [`MAX_MIME_REPORT_BYTES`](crate::MAX_MIME_REPORT_BYTES) bytes.
    pub mime: String,
    /// `true` when the body was longer than [`MAX_CHECK_SAMPLE_BYTES`], which
    /// forces both validity flags to `false`.
    pub truncated: bool,
    /// Whether the sampled bytes are canonical JSON under the `json` codec.
    pub valid_json: bool,
    /// Whether the sampled bytes validate under the `form` codec.
    pub valid_form: bool,
}

/// Records one observed request body for `blastit check`.
///
/// `raw_prefix` is the first [`MAX_CHECK_SAMPLE_BYTES`] of the body and
/// `total_len` is its real length. A body longer than the cap is `truncated`,
/// and both validity flags are forced `false`. Validity is judged **against the
/// declared `Content-Type`**: `valid_json` requires a JSON essence (and a UTF-8
/// charset) plus canonical JSON bytes, and `valid_form` requires the form
/// essence plus a body that passes [`transcode_buffered`](crate::transcode_buffered)'s form validation.
/// A codec suggestion is only safe when declaring it would accept the request
/// that was observed, so the essence gates the flag.
pub fn probe_sample(content_type: Option<&str>, raw_prefix: &[u8], total_len: u64) -> BodySample {
    let (essence, charset) = mime::parse(content_type);
    let truncated = total_len > MAX_CHECK_SAMPLE_BYTES as u64;
    let charset_ok = mime::is_utf8_charset(charset.as_deref());
    let valid_json = !truncated
        && charset_ok
        && !raw_prefix.is_empty()
        && mime::is_json_essence(&essence)
        && json::parse(raw_prefix).is_ok();
    let valid_form = !truncated
        && charset_ok
        && mime::is_form_essence(&essence)
        && form::decode(raw_prefix).is_ok();
    BodySample {
        mime: essence,
        truncated,
        valid_json,
        valid_form,
    }
}

/// Turns observed [`BodySample`]s into the codecs a route should declare.
///
/// Returns the suggested codecs in [`BodyCodec`] order (deduplicated) and
/// whether `allow_raw = true` must accompany them. A sample that validates as
/// neither JSON nor a form — including a truncated one — suggests `raw`, since
/// no structured codec can be proven to accept it. No samples suggest nothing.
pub fn suggest_fix(samples: &[BodySample]) -> (Vec<BodyCodec>, bool) {
    let mut codecs = BTreeSet::new();
    for sample in samples {
        if sample.valid_json {
            codecs.insert(BodyCodec::Json);
        } else if sample.valid_form {
            codecs.insert(BodyCodec::Form);
        } else {
            codecs.insert(BodyCodec::Raw);
        }
    }
    let allow_raw = codecs.contains(&BodyCodec::Raw);
    (codecs.into_iter().collect(), allow_raw)
}
