//! Executors, body owners, routes and groups: what a route runs and the grants it is given.

use std::collections::BTreeMap;

use blastit_ingress::IngressPolicy;

use super::*;

/// The process a route's requests are handed to (design §4.2.1).
///
/// A closed set of executor kinds rather than a `()`, so the static responder,
/// the WSGI view and the embedded PHP worker join the same table and a backend
/// registry is keyed by [`Executor::kind`]. `[route.fastcgi]` is retired and
/// produces no arm (`ADR-0010` §1: embedded PHP only, no fallback).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Executor {
    /// The route's WSGI view process; [`Executor::kind`] is `"wsgi"`.
    View,
    /// The route's embedded PHP workers; [`Executor::kind`] is `"php"`.
    ///
    /// The policy comes with the plan, so the scheduler never re-reads the
    /// route to find out what it is running.
    Php(PhpPolicy),
}

impl Executor {
    /// Every executor kind this build has: the single source of the backend
    /// kinds a registry accepts at boot.
    pub const ALL_KINDS: &'static [&'static str] = &["wsgi", "php"];

    /// The backend kind, spelled as `BackendBuilder::kind` spells it: `"wsgi"`
    /// for [`Executor::View`], `"php"` for [`Executor::Php`].
    pub fn kind(&self) -> &'static str {
        match self {
            Self::View => "wsgi",
            Self::Php(_) => "php",
        }
    }
}

/// Who declared a route's `body` (§10.3, §13.3).
///
/// A view-level `body` applies to every endpoint and has no endpoint to name in
/// a locator; an endpoint's `body` belongs to that method. Two documents can
/// lower to the same [`IngressPolicy`] and differ here, which is why this is
/// carried rather than derived from [`Route::methods`] — a view-level `body` on
/// a view with one `POST` endpoint is indistinguishable from that endpoint's own
/// `body` by the methods alone, and `check`'s `fix.to` names the node a
/// developer edits (§13.3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BodyOwner {
    /// The view's own `body`: `view upload { body raw }`.
    #[default]
    View,
    /// The endpoint's `body`: `view upload { POST "/upload" { body raw } }`.
    Endpoint,
}

/// One route of a `view`: one sandbox, one process, one uid (§6).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Route {
    pub(super) name: String,
    pub(super) sandbox: u32,
    pub(super) path: Vec<String>,
    pub(super) methods: Option<Vec<String>>,
    pub(super) groups: Vec<String>,
    pub(super) egress: bool,
    pub(super) prefork: bool,
    pub(super) grants: BTreeMap<ProxyName, Grant>,
    pub(super) ingress: Option<IngressPolicy>,
    pub(super) body_owner: BodyOwner,
    pub(super) static_policy: Option<StaticPolicy>,
    pub(super) php: Option<PhpPolicy>,
}

impl Route {
    /// Builds a route. Parsing is the only intended constructor.
    ///
    /// The route starts in sandbox `0`; a caller that knows which view it
    /// belongs to chains [`Route::with_sandbox`]. A rebuild of an existing
    /// route must chain it, or the rebuilt route claims a different sandbox
    /// than the one it was copied from.
    ///
    /// `#[doc(hidden)]`: `lower` is the only production builder, and the
    /// crate's integration tests need it to build the expected model of the
    /// §20 R8 parity oracle field by field.
    #[doc(hidden)]
    pub fn new(
        name: String,
        path: Vec<String>,
        methods: Option<Vec<String>>,
        groups: Vec<String>,
        egress: bool,
        prefork: bool,
        grants: BTreeMap<ProxyName, Grant>,
    ) -> Self {
        Self {
            name,
            sandbox: 0,
            path,
            methods,
            groups,
            egress,
            prefork,
            grants,
            ingress: None,
            body_owner: BodyOwner::View,
            static_policy: None,
            php: None,
        }
    }

    /// The same route with the owner of its `body` (§10.3, §13.3).
    ///
    /// `#[doc(hidden)]`: `lower` sets it, and the crate's integration tests chain
    /// it when their expected model carries an endpoint's `body`.
    #[doc(hidden)]
    pub fn with_body_owner(mut self, owner: BodyOwner) -> Self {
        self.body_owner = owner;
        self
    }

    /// Who declared this route's `body`: the view, or the endpoint (§10.3).
    ///
    /// It is what `check`'s `raw_ingress` finding needs to name a node the file
    /// actually has — `view upload body` for a view-level `body`, `view upload
    /// POST body` for that endpoint's (§13.3).
    pub fn body_owner(&self) -> BodyOwner {
        self.body_owner
    }

    /// The same route in the given sandbox (§7.3, §10.3).
    ///
    /// One `view` with several endpoints lowers to several routes that all
    /// carry that view's sandbox, so they share one uid, one socket directory
    /// and one worker. The retired TOML reader numbers one sandbox per route,
    /// which is what today's per-route uid table does.
    ///
    /// `#[doc(hidden)]`: the crate's integration tests build the expected model
    /// of the §20 R8 parity oracle with it.
    #[doc(hidden)]
    pub fn with_sandbox(mut self, sandbox: u32) -> Self {
        self.sandbox = sandbox;
        self
    }

    /// The same route with its retired `[route.static]`-shaped block (`R1`).
    ///
    /// No `Blastfile` can set it: a static site is a top-level `static` mount.
    /// It stays in the model, and in `check_static`'s coverage, until the
    /// per-route pair is removed.
    pub(crate) fn with_static(mut self, static_policy: Option<StaticPolicy>) -> Self {
        self.static_policy = static_policy;
        self
    }

    /// The same route with its retired `[route.php]`-shaped block (`ADR-0010`
    /// §2).
    ///
    /// No `Blastfile` can set it: PHP is one `entrypoint php` for every view.
    /// It stays in the model until that pair is removed.
    pub(crate) fn with_php(mut self, php: Option<PhpPolicy>) -> Self {
        self.php = php;
        self
    }

    /// The same route with its `[route.ingress]` policy, if it declared one
    /// (§4.2 A, `ADR-0006`).
    ///
    /// `None` is the fail-closed default: R12 turns any non-empty body into a
    /// `413` for a route that declares nothing.
    pub fn with_ingress(mut self, ingress: Option<IngressPolicy>) -> Self {
        self.ingress = ingress;
        self
    }

    /// The route's name, as it appears in `environ["blastit.route"]` and in the
    /// event stream (§8.1).
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The view this route belongs to (§7.3, §10.3).
    ///
    /// Several routes of one `view` — its several endpoints — carry the same
    /// sandbox and therefore the same uid, one private socket directory and one
    /// worker; the next view takes the next sandbox. The retired TOML reader
    /// numbers one sandbox per route, so its routes number exactly as they did
    /// before [`Route::sandbox`] existed.
    pub fn sandbox(&self) -> u32 {
        self.sandbox
    }

    /// The path regexes, in matching order, exactly as written (§6).
    pub fn path(&self) -> &[String] {
        &self.path
    }

    /// The methods this route answers, if it restricts them.
    ///
    /// `None` means any method the front end lets through — not any byte
    /// string (§8.4).
    ///
    /// A `Blastfile` view that declares `GET` answers `HEAD` too. Lowering
    /// normalises the list before the route exists, so `HEAD` is already in
    /// this list and request matching itself compares exact strings (§8.4).
    pub fn methods(&self) -> Option<&[String]> {
        self.methods.as_deref()
    }

    /// The groups this route takes grants from.
    pub fn groups(&self) -> &[String] {
        &self.groups
    }

    /// Whether the route may open outbound connections (§7.3).
    pub fn egress(&self) -> bool {
        self.egress
    }

    /// Whether the view process is forked at startup instead of on first use
    /// (§8 sizing).
    pub fn prefork(&self) -> bool {
        self.prefork
    }

    /// The route's inline grants, by proxy.
    pub fn grants(&self) -> &BTreeMap<ProxyName, Grant> {
        &self.grants
    }

    /// The route's inline grant on one proxy.
    pub fn grant(&self, proxy: &ProxyName) -> Option<&Grant> {
        self.grants.get(proxy)
    }

    /// The `[route.ingress]` policy, or `None` when the route declared none
    /// (`R11`).
    ///
    /// `None` behaves exactly like [`blastit_ingress::BodyCodec::None`]: the
    /// route may receive an empty body and nothing else.
    pub fn ingress(&self) -> Option<IngressPolicy> {
        self.ingress
    }

    /// The route's `[route.static]` block, or `None` when the route declares
    /// none and the responder answers nothing for it (`R1`).
    pub fn static_policy(&self) -> Option<&StaticPolicy> {
        self.static_policy.as_ref()
    }

    /// The route's `[route.php]` block, or `None` when the route is not a PHP
    /// route (`ADR-0010` §2).
    ///
    /// `Some` makes the route its own executor ([`Executor::Php`]): it needs no
    /// `app`, and every request the responder does not answer from
    /// `[route.static]` reaches `entry` inside an embedded `libphp` worker.
    pub fn php(&self) -> Option<&PhpPolicy> {
        self.php.as_ref()
    }

    /// Whether this is the method-unrestricted catch-all `--learn` inserts new
    /// routes above (`R28`, `ADR-0003`).
    ///
    /// Every spelling that matches every request counts. The bare string
    /// `path = ".*"` parses to `[".*"]`, and `path = ['.*']` is the same list;
    /// an anchored `^.*$` matches the same requests. The lowered form of a
    /// `Blastfile` `view app "/*"` is `/.*` (§4.3), so it counts
    /// too: `--learn` inserts new views above the catch-all it finds in either
    /// document. A catch-all restricted to some methods is not unrestricted: a
    /// request with another method still falls through to the route below it.
    pub fn is_unrestricted_catch_all(&self) -> bool {
        self.methods.is_none()
            && self
                .path
                .iter()
                .any(|pattern| matches!(pattern.as_str(), ".*" | "^.*$" | "/.*"))
    }
}

/// A `[group.<name>]` section: grants several routes share (§6).
///
/// A group grants nothing until it is attached, to routes or globally.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub(super) name: String,
    pub(super) grants: BTreeMap<ProxyName, Grant>,
}

impl Group {
    /// Builds a group. Parsing is the only intended constructor.
    ///
    /// `#[doc(hidden)]`: `lower` is the only production builder, and the
    /// crate's integration tests need it to build the expected model of the
    /// §20 R8 parity oracle field by field.
    #[doc(hidden)]
    pub fn new(name: String, grants: BTreeMap<ProxyName, Grant>) -> Self {
        Self { name, grants }
    }

    /// The group's name, as routes refer to it.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The group's grants, by proxy.
    pub fn grants(&self) -> &BTreeMap<ProxyName, Grant> {
        &self.grants
    }

    /// The group's grant on one proxy.
    pub fn grant(&self, proxy: &ProxyName) -> Option<&Grant> {
        self.grants.get(proxy)
    }
}
