//! Framing-header rewrite for a transcoded body: every stale framing header is
//! stripped, then exactly one canonical pair is appended.

/// Strips every stale framing header, then appends one canonical pair.
///
/// `Content-Length`, `Content-Type`, `Transfer-Encoding`, `Content-Encoding`
/// and `Expect` are removed case-insensitively from `headers`; then the
/// canonical `Content-Type` (when `content_type` is `Some`) and exactly one
/// `Content-Length` for `body_len` are appended. A view therefore never sees a
/// stale `HTTP_TRANSFER_ENCODING=chunked`, a duplicate length, or an `Expect`
/// the body no longer satisfies.
pub fn apply_transcoded_headers(
    headers: &mut Vec<(Vec<u8>, Vec<u8>)>,
    content_type: Option<&'static str>,
    body_len: usize,
) {
    headers.retain(|(name, _)| !is_framing_header(name));
    if let Some(content_type) = content_type {
        headers.push((b"Content-Type".to_vec(), content_type.as_bytes().to_vec()));
    }
    headers.push((
        b"Content-Length".to_vec(),
        body_len.to_string().into_bytes(),
    ));
}

/// Whether `name` is one of the framing headers a transcode invalidates.
fn is_framing_header(name: &[u8]) -> bool {
    name.eq_ignore_ascii_case(b"content-length")
        || name.eq_ignore_ascii_case(b"content-type")
        || name.eq_ignore_ascii_case(b"transfer-encoding")
        || name.eq_ignore_ascii_case(b"content-encoding")
        || name.eq_ignore_ascii_case(b"expect")
}
