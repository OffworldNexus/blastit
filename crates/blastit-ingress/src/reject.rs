//! The refusals of request-body ingress and the HTTP status each one maps to.

/// Why a request body was refused.
///
/// Every variant is a `400 Bad Request` except [`IngressReject::BodyNotAllowed`],
/// which is the `413` of `R12`. Callers match on the variant; the `Display`
/// text is for humans and never contains body bytes.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IngressReject {
    /// A `json`/`form` route received a non-identity `Content-Encoding`.
    #[error(
        "content-encoding {observed} is not supported on a structured body; send identity-encoded bytes"
    )]
    ContentEncodingNotSupported {
        /// The offending `Content-Encoding`, capped for a report.
        observed: String,
    },
    /// The `Content-Type` essence is not the one the codec requires.
    #[error("expected content-type {expected}, observed {observed}")]
    ContentTypeMismatch {
        /// The essence the codec accepts.
        expected: &'static str,
        /// The observed essence, capped for a report.
        observed: String,
    },
    /// The `Content-Type` charset is not UTF-8.
    #[error("charset {observed} is not supported; send charset=utf-8")]
    CharsetNotUtf8 {
        /// The observed charset, capped for a report.
        observed: String,
    },
    /// A body byte arrived on a route that accepts no body (`413`).
    #[error("this route accepts no request body")]
    BodyNotAllowed,
    /// A `json` route received a zero-byte body.
    #[error("an empty body is not valid JSON")]
    EmptyJsonBody,
    /// The JSON body is not valid UTF-8.
    #[error("JSON body is not valid UTF-8")]
    JsonNotUtf8,
    /// The JSON body starts with a UTF-8 byte-order mark.
    #[error("JSON body must not start with a byte-order mark")]
    JsonBom,
    /// The JSON body has bytes after its top-level value.
    #[error("JSON body has trailing bytes after the top-level value")]
    JsonTrailingBytes,
    /// The JSON body nests deeper than [`MAX_JSON_DEPTH`](crate::MAX_JSON_DEPTH).
    #[error("JSON body nests deeper than the 64-level limit")]
    JsonTooDeep,
    /// A JSON object repeats a key.
    #[error("JSON object repeats a key")]
    JsonDuplicateKey,
    /// An integer JSON lexeme is outside `[i64::MIN, u64::MAX]`.
    #[error("JSON integer is outside the exact 64-bit range")]
    JsonIntegerOutOfRange,
    /// A JSON number lexeme is not a finite `f64`.
    #[error("JSON number is outside the finite f64 range")]
    JsonNumberOutOfRange,
    /// A JSON string contains a lone UTF-16 surrogate escape.
    #[error("JSON string contains a lone surrogate escape")]
    JsonLoneSurrogate,
    /// The JSON body is not valid RFC 8259.
    #[error("JSON body is not valid RFC 8259")]
    JsonSyntax,
    /// A form component contains a `%` that is not followed by two hex digits.
    #[error("form body contains a malformed percent escape")]
    FormBadEscape,
    /// A form component does not decode to UTF-8.
    #[error("form body does not decode to UTF-8")]
    FormNotUtf8,
    /// A form component decodes to a NUL byte.
    #[error("form body must not contain a NUL byte")]
    FormNul,
}

impl IngressReject {
    /// The HTTP status the scheduler answers with: `413` for a body on a route
    /// that takes none, `400` for every other rejection.
    pub fn status(&self) -> u16 {
        match self {
            Self::BodyNotAllowed => 413,
            _ => 400,
        }
    }
}
