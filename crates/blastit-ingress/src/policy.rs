//! The codec a route declares in `[route.ingress]`.

use serde::{Deserialize, Serialize};

/// How one route's request body is decoded and re-encoded.
///
/// The serialised spelling is the manifest's: `"json"`, `"form"`, `"none"`,
/// `"raw"` (`body = …` in `[route.ingress]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BodyCodec {
    /// Strict RFC 8259 JSON, re-encoded canonically with sorted keys.
    Json,
    /// `application/x-www-form-urlencoded`, re-encoded canonically.
    Form,
    /// No body at all: any body byte is a `413`.
    None,
    /// The body is streamed through unchanged with no scheduler buffer.
    Raw,
}

/// One route's `[route.ingress]` policy.
///
/// `None` at the use site means the route declared no `[route.ingress]`, which
/// is fail-closed exactly like [`BodyCodec::None`]: the route may receive an
/// empty body and nothing else (`R12`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct IngressPolicy {
    /// The codec the route declared.
    pub body: BodyCodec,
    /// Whether `body = "raw"` also carried `allow_raw = true` in the manifest.
    ///
    /// Only meaningful for [`BodyCodec::Raw`]; the manifest rejects the key on
    /// every other codec.
    pub allow_raw: bool,
}
