//! The keys a fair flow is known by, and the cost a request is charged.

use std::fmt;

use blastit_frame::values_of;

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
pub(crate) const OVERFLOW_OUTER: OuterKey = OuterKey {
    family: 0,
    masked: 0,
};

/// The one inner flow that every inner flow that does not fit shares.
pub(crate) const INNER_OVERFLOW: u64 = u64::MAX;

/// What a request cost the view process that served it, in nanoseconds.
///
/// The scheduler passes what it will charge, already clamped to the time it
/// observed itself: a view process is sandboxed and may be compromised, so its
/// number is untrusted (§2.4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Cost(pub(crate) u64);

/// The mask of an IPv4 prefix, clamped to the family's width.
pub(crate) fn mask32(prefix: u8) -> u32 {
    let prefix = prefix.min(32);
    if prefix == 0 {
        0
    } else {
        u32::MAX << (32 - prefix)
    }
}

/// The mask of an IPv6 prefix, clamped to the family's width.
pub(crate) fn mask128(prefix: u8) -> u128 {
    let prefix = prefix.min(128);
    if prefix == 0 {
        0
    } else {
        u128::MAX << (128 - prefix)
    }
}

/// Every `name=value` pair of every `Cookie` header, in order.
///
/// Takes the headers as an iterator of borrowed slices so it reads the same
/// pairs whether they were decoded into owned `Vec`s or are still in the
/// `REQ_HEAD` payload.
pub(crate) fn collect_cookies<'h, I>(headers: I) -> Vec<(String, String)>
where
    I: Iterator<Item = (&'h [u8], &'h [u8])>,
{
    let mut cookies = Vec::new();
    for value in values_of(headers, "cookie") {
        let Ok(value) = std::str::from_utf8(value) else {
            continue;
        };
        for pair in value.split(';') {
            let pair = pair.trim();
            if let Some((name, value)) = pair.split_once('=') {
                cookies.push((name.trim().to_string(), value.trim().to_string()));
            }
        }
    }
    cookies
}
