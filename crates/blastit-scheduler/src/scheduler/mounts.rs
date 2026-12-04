//! Static mounts and the router resolution of a request target.

use super::*;

/// What routing a request target produced.
pub(super) enum Resolution {
    /// The target cannot be routed: a `400` (§2.4). The decode or a C0 byte
    /// failed before any mount was consulted.
    Bad,
    /// A mount claimed the path and the resolver refuses it (`..`, a backslash,
    /// a leading `//`, a path over the ceiling): `400` final (§9.2 step 0).
    #[cfg(feature = "static")]
    MountRefused,
    /// A mount matched and the resolved path is a dotfile or a PHP source:
    /// `404` final, before any view (§9.2 step 2's `Hidden`).
    #[cfg(feature = "static")]
    Hidden,
    /// A view's path pattern matched but no view declared this method: `405`
    /// with the union of their declared methods (§9.2 step 4).
    MethodNotAllowed {
        /// The `Allow` header value, in declaration order.
        allow: String,
    },
    /// The health path, answered by the scheduler itself.
    Health,
    /// Nothing matched: a `404` (§2.4), the `--learn` fallback, or a mount that
    /// answered nothing and whose `fallback` did not either.
    Unrouted {
        /// The decoded target path, used only by the `--learn` fallback to
        /// attribute the request (`R26`).
        path: String,
        /// The mount that claims this path, when one does (§9.2 step 1).
        #[cfg(feature = "static")]
        mount: Option<MountHead>,
    },
    /// A route, one of its rules, and the `PATH_INFO` that matched.
    Routed {
        /// Route index.
        route: usize,
        /// Index of the matching path regex.
        rule: u32,
        /// The decoded, stripped path.
        path_info: String,
        /// The mount that claims this path, when one does: its file answers
        /// before the view, and its `fallback` answers after it (§9.2).
        #[cfg(feature = "static")]
        mount: Option<MountHead>,
    },
}

/// One matched mount and the request path below its prefix (§9.2).
#[cfg(feature = "static")]
pub(super) struct MountHead {
    /// Index of the mount in `SchedulerConfig::mounts`.
    pub(super) mount: usize,
    /// The decoded request path with the mount's prefix removed, split into
    /// segments: `StaticRoot::resolve`'s input. The dotfile and PHP-source
    /// rules were applied to the **full** path before the strip.
    pub(super) segments: Vec<String>,
}

#[cfg(feature = "static")]
impl Resolution {
    /// The mount that claims this request, if any.
    pub(super) fn mount(&self) -> Option<&MountHead> {
        match self {
            Self::Unrouted { mount, .. } | Self::Routed { mount, .. } => mount.as_ref(),
            Self::Bad | Self::Health | Self::MethodNotAllowed { .. } => None,
            Self::MountRefused | Self::Hidden => None,
        }
    }
}

/// The head half of a request to a route with `[route.static]` (design §4.3
/// steps 3–4, §4.4).
///
/// Built in [`Scheduler::begin_raw`] while the head is still the borrowed
/// payload, so [`Request`] keeps no header list: the answer is built from the
/// two facts this carries and the segments the resolver takes.
#[cfg(feature = "static")]
pub(super) enum StaticHead {
    /// Steps 3–4 passed: `dispatch_static` resolves these segments once the
    /// request holds a slot, so a queued request opens no descriptor.
    Resolve {
        /// The mount whose root answers this path (§9.2 step 1).
        mount: usize,
        /// The path below the mount's prefix, split into segments.
        segments: Vec<String>,
        /// `rewrite::declares_body` for this head.
        has_body: bool,
        /// The `If-None-Match` the responder honours for a `304` (§4.5).
        if_none_match: Option<Vec<u8>>,
    },
}

impl Scheduler {
    /// The static head half of §9.2 and §4.4's `has_body`.
    ///
    /// Runs while the head is still the borrowed payload, so nothing it returns
    /// borrows the request: [`Request`] keeps no header list, and this is where
    /// the one `declares_body` bit and the `If-None-Match` the responder honours
    /// come from. `None` for a request no mount claims, which takes the view
    /// path unchanged.
    ///
    /// The segments are already decoded and split, and the dotfile and
    /// PHP-source rules were applied to the full path in [`Scheduler::resolve`],
    /// so a refused (`400`) or hidden (`404`) path is answered there, before
    /// `admit_ready`: no slot is taken, nothing queues, and no `..` probe can
    /// turn into a `503` (§9.2).
    #[cfg(feature = "static")]
    pub(super) fn static_head(
        &self,
        head: &ReqHeadView<'_>,
        resolution: &Resolution,
    ) -> Option<StaticHead> {
        let mount = resolution.mount()?;
        let headers: Vec<(Vec<u8>, Vec<u8>)> = head
            .headers()
            .map(|(name, value)| (name.to_vec(), value.to_vec()))
            .collect();
        let has_body = declares_body(&headers);
        let if_none_match = head
            .headers()
            .find(|(name, _)| name.eq_ignore_ascii_case(b"if-none-match"))
            .map(|(_, value)| value.to_vec());
        Some(StaticHead::Resolve {
            mount: mount.mount,
            segments: mount.segments.clone(),
            has_body,
            if_none_match,
        })
    }

    /// The `[route.ingress]` plan for a routed request, from its head alone.
    ///
    /// The head is still the raw payload's borrowed view here (see
    /// [`Scheduler::begin_raw`]), so the method and the three headers the plan
    /// reads are taken from it without decoding or copying the rest — the same
    /// head the view will receive byte for byte.
    ///
    /// A request the scheduler answers itself never reaches a view, so it has
    /// no ingress to honour and may only ever hold an empty body.
    ///
    /// A routed request whose head **declares** a body is refused here, before
    /// it is dispatched: `Content-Length: 0` and a chunked head are the only
    /// shapes that may still be empty, and only `REQ_END` proves it (see
    /// [`Scheduler::begin_raw`]).
    ///
    /// `Err` carries the status the scheduler answers with (`400` for a codec
    /// mismatch, `413` for a body on a route that takes none).
    pub(super) fn plan_request_body(
        &self,
        head: &ReqHeadView<'_>,
        resolution: &Resolution,
    ) -> Result<BodyPlan, u16> {
        let Resolution::Routed { route, .. } = resolution else {
            return Ok(BodyPlan::AllowEmptyOnly);
        };
        // A route with no `[route.ingress]` may only ever hold an empty body.
        // `plan_body` already answers a declared non-zero length with
        // `BodyNotAllowed` — the `413` of `R12` — and it is asked here, from
        // the head, so that answer is synchronous: no view has the head yet,
        // no body byte has arrived and no `REQ_END` is needed. Only the length
        // is read, so none of the three header `String`s below is built for
        // the routes that declare no ingress at all.
        let Some(policy) = self.routes.get(*route).and_then(|route| route.ingress) else {
            let method = std::str::from_utf8(head.method()).unwrap_or_default();
            return plan_body(method, None, None, None, declared_content_length(head))
                .map_err(|reject| reject.status());
        };
        let method = String::from_utf8_lossy(head.method()).into_owned();
        let content_type = head_header_text(head, b"content-type");
        let content_encoding = head_header_text(head, b"content-encoding");
        let content_length = declared_content_length(head);
        plan_body(
            &method,
            Some(policy),
            content_type.as_deref(),
            content_encoding.as_deref(),
            content_length,
        )
        .map_err(|reject| reject.status())
    }
}

pub(super) fn header_text(head: &ReqHead, name: &[u8]) -> Option<String> {
    head.headers
        .iter()
        .find(|(header, _)| header.eq_ignore_ascii_case(name))
        .and_then(|(_, value)| std::str::from_utf8(value).ok())
        .map(str::to_owned)
}

/// The first value of `name` in a head still in its raw payload, as text.
///
/// The same read as [`header_text`], over the borrowed [`ReqHeadView`] the
/// scheduler plans a request's body from: the header list is walked in place,
/// so neither the head nor the value is copied until it is actually needed.
pub(super) fn head_header_text(head: &ReqHeadView<'_>, name: &[u8]) -> Option<String> {
    head.headers()
        .find(|(header, _)| header.eq_ignore_ascii_case(name))
        .and_then(|(_, value)| std::str::from_utf8(value).ok())
        .map(str::to_owned)
}

/// The `Content-Length` a head still in its raw payload declares, if any.
///
/// The header list is walked in place, so no `String` is built for a route that
/// declares no ingress and reads only this. A length this build cannot parse
/// (a non-ASCII value, a sign, a bad digit) is `u64::MAX`: a declared body this
/// build cannot size is treated as unbounded, so it fails closed instead of
/// looking like zero.
pub(super) fn declared_content_length(head: &ReqHeadView<'_>) -> Option<u64> {
    head.headers()
        .find(|(name, _)| name.eq_ignore_ascii_case(b"content-length"))
        .map(|(_, value)| {
            std::str::from_utf8(value)
                .ok()
                .and_then(|text| text.trim().parse::<u64>().ok())
                .unwrap_or(u64::MAX)
        })
}
