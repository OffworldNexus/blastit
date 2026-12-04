//! Flow identity: the IP prefix and the client fingerprint a request is queued under.

use std::fmt;

/// Identifies the flow a request belongs to: one client fingerprint (inner)
/// inside one IP prefix (outer).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct FlowRef {
    /// The IP prefix every request of this flow shares.
    pub(crate) outer: OuterKey,
    /// The hash of the client address and the configured headers and cookies.
    pub(crate) inner: u64,
}

impl fmt::Debug for FlowRef {
    /// Prints the IP prefix and **not** the inner key: that key is a hash of
    /// header and cookie values, and a hash of a secret is still a secret's
    /// shadow (§8.1: header values are never logged).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FlowRef")
            .field("outer", &self.outer)
            .field("inner", &"<hidden>")
            .finish()
    }
}

/// An IP prefix. An IPv4 address is stored in the low 32 bits of `masked`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub(crate) struct OuterKey {
    /// 4 or 6. `0` marks the overflow flow, which is not a prefix at all.
    pub(crate) family: u8,
    /// The address with everything outside the prefix cleared.
    pub(crate) masked: u128,
}

/// The one flow every outer flow that does not fit shares.
pub(super) const OVERFLOW_OUTER: OuterKey = OuterKey {
    family: 0,
    masked: 0,
};
/// The one inner flow that every inner flow that does not fit shares.
pub(super) const INNER_OVERFLOW: u64 = u64::MAX;
