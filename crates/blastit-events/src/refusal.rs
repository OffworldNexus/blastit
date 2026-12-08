//! Refusals made before a request or connection reached a view: the database
//! proxy's and http's, each with the reason it gave.

/// Why the database proxy refused a connection.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum PgRefuseReason {
    /// The uid that connected is not allowed to use the proxy.
    CredentialsMismatch,
    /// `BLASTIT_PROXY_<NAME>_MAX_CONNECTIONS` is reached.
    TooManyConnections,
    /// The upstream database could not be reached.
    UpstreamUnreachable,
    /// Anything else, from the proxy's own wording.
    Other(String),
}

impl PgRefuseReason {
    /// The name used in the JSON stream.
    pub fn as_str(&self) -> &str {
        match self {
            Self::CredentialsMismatch => "credentials_mismatch",
            Self::TooManyConnections => "too_many_connections",
            Self::UpstreamUnreachable => "upstream_unreachable",
            Self::Other(reason) => reason,
        }
    }
}

/// A refused connection to a proxy (§8.1 `pg.refused`).
#[derive(Debug, Clone, PartialEq)]
pub struct PgRefused {
    pub(crate) proxy: String,
    pub(crate) reason: PgRefuseReason,
}

impl PgRefused {
    /// A refusal record.
    pub fn new(proxy: impl Into<String>, reason: PgRefuseReason) -> Self {
        Self {
            proxy: proxy.into(),
            reason,
        }
    }

    /// The proxy name from the manifest.
    pub fn proxy(&self) -> &str {
        &self.proxy
    }

    /// Why the connection was refused.
    pub fn reason(&self) -> &PgRefuseReason {
        &self.reason
    }
}

/// A refusal of blastit's own boot, before anything served (`init.refused`, `error`).
///
/// `message` is the sentence a reader sees. `os_error` is the raw OS error the refusal failed
/// on, when one did (`98` for a port another process holds): data for a log reader, set beside
/// the sentence and never read back out of it. No app printed it, so `component` is `init`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitRefused {
    pub(crate) message: String,
    pub(crate) os_error: Option<i32>,
}

impl InitRefused {
    /// A refusal record.
    pub fn new(message: impl Into<String>, os_error: Option<i32>) -> Self {
        Self {
            message: message.into(),
            os_error,
        }
    }

    /// The sentence the refusal printed.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The raw OS error the refusal failed on, when it failed on one.
    pub fn os_error(&self) -> Option<i32> {
        self.os_error
    }
}

/// Why http refused a request before the scheduler saw it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum RejectReason {
    /// The request line or headers are malformed, `400`.
    MalformedRequest,
    /// A header block exceeds `BLASTIT_MAX_HEADER_BYTES`, `431`.
    HeaderTooLarge,
    /// A body exceeds `BLASTIT_MAX_BODY_BYTES`, `413`.
    BodyTooLarge,
    /// An `Upgrade` other than a websocket handshake (`h2c` and the like), `501`.
    UpgradeUnsupported,
    /// Anything else.
    Other(String),
}

impl RejectReason {
    /// The name used in the JSON stream.
    pub fn as_str(&self) -> &str {
        match self {
            Self::MalformedRequest => "malformed_request",
            Self::HeaderTooLarge => "header_too_large",
            Self::BodyTooLarge => "body_too_large",
            Self::UpgradeUnsupported => "upgrade_unsupported",
            Self::Other(reason) => reason,
        }
    }
}

/// A request refused before it reached the scheduler (§8.1 `http.rejected`).
#[derive(Debug, Clone, PartialEq)]
pub struct HttpRejected {
    pub(crate) remote_addr: String,
    pub(crate) status: u16,
    pub(crate) reason: RejectReason,
}

impl HttpRejected {
    /// A rejection record.
    pub fn new(remote_addr: impl Into<String>, status: u16, reason: RejectReason) -> Self {
        Self {
            remote_addr: remote_addr.into(),
            status,
            reason,
        }
    }

    /// The client address, as far as http can tell.
    pub fn remote_addr(&self) -> &str {
        &self.remote_addr
    }

    /// The status sent, for example `400`, `413`, `431` or `501`.
    pub fn status(&self) -> u16 {
        self.status
    }

    /// Why the request was refused.
    pub fn reason(&self) -> &RejectReason {
        &self.reason
    }
}
