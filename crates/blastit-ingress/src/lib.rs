//! Request-body ingress validation and canonical re-encoding (design §4.2 A,
//! `ADR-0006`, `R14..R16`).
//!
//! A manifest route may declare `[route.ingress]` with `body = "json"`,
//! `"form"`, `"none"` or `"raw"`. The scheduler asks this crate what to do with
//! a request body, and for the structured codecs (`json`, `form`) hands the
//! bytes over to be decoded, validated and re-encoded before a view process
//! ever sees them. Every step fails closed: a body this crate cannot prove
//! canonical is a `400`, never a pass-through.
//!
//! The work is split in two so `raw` uploads never buffer:
//!
//! * [`plan_body`] reads only the request head. [`BodyCodec::Raw`] becomes
//!   [`BodyPlan::StreamPassthrough`] — the scheduler forwards frames through
//!   its `1 MiB` credit windows with **zero** body buffer (`R16`). A route with
//!   no `[route.ingress]` or `body = "none"` becomes
//!   [`BodyPlan::AllowEmptyOnly`], and any declared byte is a `413`. A
//!   non-identity `Content-Encoding` on `json`/`form` is a `400`, because
//!   compressed bytes would otherwise bypass validation.
//! * [`transcode_buffered`] runs on the buffered bytes of a `json` or `form`
//!   body and returns the canonical re-encoding plus the one `Content-Type` the
//!   view should see. [`apply_transcoded_headers`] then strips every stale
//!   framing header and appends exactly one `Content-Type` and one
//!   `Content-Length`.
//!
//! The `json` codec is strict RFC 8259 over UTF-8: a BOM, trailing bytes, a
//! duplicate object key, nesting deeper than [`MAX_JSON_DEPTH`], a lone
//! surrogate, or an integer lexeme outside `[i64::MIN, u64::MAX]` is a `400`.
//! The `form` codec validates every `%XX` escape, the decoded UTF-8 and the
//! absence of NUL bytes. `blastit check` samples bodies with [`probe_sample`]
//! and turns them into a manifest suggestion with [`suggest_fix`].
//!
//! Nothing in this crate may read a credential or log a body: the body sample
//! carries a MIME essence and three booleans, never bytes, and every rejection
//! names the rule, never the payload.
//!
//! ```
//! use blastit_ingress::{BodyCodec, BodyPlan, IngressPolicy, plan_body};
//!
//! let policy = IngressPolicy {
//!     body: BodyCodec::Json,
//!     allow_raw: false,
//! };
//! assert_eq!(
//!     plan_body("POST", Some(policy), Some("application/json"), None, Some(2)),
//!     Ok(BodyPlan::Buffer {
//!         codec: BodyCodec::Json
//!     })
//! );
//! ```
#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod form;
mod headers;
mod json;
mod mime;
mod plan;
mod policy;
mod reject;
mod sample;
mod transcode;

pub use headers::apply_transcoded_headers;
pub use plan::{BodyPlan, plan_body};
pub use policy::{BodyCodec, IngressPolicy};
pub use reject::IngressReject;
pub use sample::{BodySample, probe_sample, suggest_fix};
pub use transcode::{TranscodedBody, transcode_buffered};

/// Deepest JSON nesting the `json` codec accepts.
///
/// `serde_json`'s own parser is recursive; this bound keeps a hostile document
/// from reaching it with a nesting depth that would exhaust a thread's stack.
/// A document nested exactly `64` deep passes; `65` is a `400`.
pub const MAX_JSON_DEPTH: usize = 64;

/// Longest MIME essence kept in a body-sample report, in bytes.
///
/// The essence is lowercased ASCII and cut at this many bytes, so a hostile
/// `Content-Type` cannot grow a `blastit check` report without bound.
pub const MAX_MIME_REPORT_BYTES: usize = 64;

/// Most request-body bytes `blastit check` probes for its body sample.
///
/// A body longer than this is sampled as truncated: `valid_json` and
/// `valid_form` are forced `false`, and the suggested codecs fall back to
/// `raw`. The WSGI gate spools at most this many bytes per request.
pub const MAX_CHECK_SAMPLE_BYTES: usize = 64 * 1024;

/// Splits `Content-Type` into `(lowercase_essence_capped_64b, optional_charset)`.
///
/// The essence is the part before the first `;`, trimmed and ASCII-lowercased.
/// Every parameter is dropped except `charset` (so `multipart/form-data;
/// boundary=…` yields a bare `multipart/form-data`); the first `charset` is
/// returned trimmed, unquoted and ASCII-lowercased. A missing or empty
/// `Content-Type` reports the essence `"none"`.
pub fn parse_mime(content_type: Option<&str>) -> (String, Option<String>) {
    mime::parse(content_type)
}
