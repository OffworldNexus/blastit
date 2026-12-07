//! The `websocket` record: a socket the client has its `101` for, logged while it
//! is open (ADR-0018 point 8). The `request` record still reports the socket
//! once, at its close, with the status it was answered.

use crate::request::strip_query;

/// An open websocket: the method and routed path of the upgrade, with the query
/// string dropped the way [`crate::RequestInfo`] drops it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebSocketOpen {
    pub(crate) method: String,
    pub(crate) path: String,
}

impl WebSocketOpen {
    /// The open socket of an upgrade `method` `request_target`, with everything
    /// from the first `?` on (the query string) dropped.
    pub fn from_target(method: impl Into<String>, request_target: &str) -> Self {
        Self {
            method: method.into(),
            path: strip_query(request_target).to_owned(),
        }
    }

    /// The upgrade's request method, as received.
    pub fn method(&self) -> &str {
        &self.method
    }

    /// The routed path: the request target without its query string.
    pub fn path(&self) -> &str {
        &self.path
    }
}
