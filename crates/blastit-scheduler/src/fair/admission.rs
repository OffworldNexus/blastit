//! Admission: resolving a request's flow from its peer and headers, handing out
//! the overflow flows once the tables are full, and deriving the keys.

use std::hash::{BuildHasher, Hasher};
use std::net::IpAddr;
use std::time::Instant;

use blastit_frame::{ReqHeadView, values_of};

use super::flow::{InnerFlow, OuterFlow};
use super::key::{FlowRef, INNER_OVERFLOW, OVERFLOW_OUTER, OuterKey};
use super::queue::FairQueue;

impl FairQueue {
    /// The flow a new request belongs to, read from a head that has not been
    /// decoded.
    ///
    /// `http.chan` requests are not decoded into a [`blastit_frame::ReqHead`]
    /// (see [`ReqHeadView`]), so the headers arrive borrowed out of the frame's
    /// payload. This shares [`FairQueue::resolve_iter`] with every other
    /// head-reading entry point, so the flow — and hence the scheduling — is
    /// the same whichever path read the head (D5).
    pub(crate) fn resolve_view(
        &mut self,
        peer: &str,
        head: &ReqHeadView<'_>,
        now: Instant,
    ) -> FlowRef {
        self.resolve_iter(peer, head.headers(), now)
    }

    /// The flow a new request belongs to (see the [fair module](crate::fair) documentation), over
    /// headers as borrowed slices.
    ///
    /// Both entry points above meet here, and everything that reads header
    /// values — the client-IP resolver and the inner key — is reached only from
    /// here, so the two paths cannot drift.
    ///
    /// This also counts the request as **admitted**: the flow is held until
    /// [`FairQueue::release`] is called for it, which is what keeps a flow that
    /// is being served from being collected.
    ///
    /// `now` is the caller's clock, the one [`FairQueue::release`] and
    /// [`FairQueue::gc`] compare `last_active` against.
    fn resolve_iter<'h, I>(&mut self, peer: &str, headers: I, now: Instant) -> FlowRef
    where
        I: Iterator<Item = (&'h [u8], &'h [u8])> + Clone,
    {
        let burst = self.cfg.burst_ns();
        let Some(ip) = self
            .cfg
            .client_ip
            .resolve_iter(peer, headers.clone())
            .map(|c| c.ip())
        else {
            // Not an address at all: the overflow flow is exactly where
            // "everything we cannot tell apart" belongs.
            return self.admit(OVERFLOW_OUTER, INNER_OVERFLOW, burst, now);
        };

        let base_outer = self.outer_key(ip);
        let outer =
            if self.outers.contains_key(&base_outer) || self.outers.len() < self.cfg.outer_max {
                base_outer
            } else {
                match self.overflow_outer {
                    Some(key) if self.outers.contains_key(&key) => key,
                    _ => {
                        self.overflow_outer = Some(OVERFLOW_OUTER);
                        OVERFLOW_OUTER
                    }
                }
            };

        let candidate = self.inner_key(headers, ip);
        let inner = match self.outers.get(&outer) {
            Some(outer_flow)
                if outer_flow.inners.contains_key(&candidate)
                    || (outer_flow.inners.len() < self.cfg.inner_max_per_outer
                        && self.inner_count < self.cfg.inner_max) =>
            {
                candidate
            }
            None if self.inner_count < self.cfg.inner_max => candidate,
            _ => INNER_OVERFLOW,
        };
        self.admit(outer, inner, burst, now)
    }

    /// Count one request as admitted to `outer`/`inner`, creating what is
    /// missing.
    fn admit(&mut self, outer: OuterKey, inner: u64, burst: u64, now: Instant) -> FlowRef {
        let v = self.v;
        let outer_flow = self
            .outers
            .entry(outer)
            .or_insert_with(|| OuterFlow::new(v, burst));
        outer_flow.in_flight = outer_flow.in_flight.saturating_add(1);
        outer_flow.last_active = now;
        let outer_v = outer_flow.v;
        if !outer_flow.inners.contains_key(&inner) {
            self.inner_count = self.inner_count.saturating_add(1);
        }
        let inner_flow = outer_flow
            .inners
            .entry(inner)
            .or_insert_with(|| InnerFlow::new(outer_v, burst));
        inner_flow.in_flight = inner_flow.in_flight.saturating_add(1);
        inner_flow.last_active = now;
        FlowRef { outer, inner }
    }

    /// The outer flow key of one address.
    fn outer_key(&self, ip: IpAddr) -> OuterKey {
        match ip {
            IpAddr::V4(v4) => OuterKey {
                family: 4,
                masked: u128::from(u32::from(v4) & mask32(self.cfg.outer_prefix_v4)),
            },
            IpAddr::V6(v6) => OuterKey {
                family: 6,
                masked: u128::from(v6) & mask128(self.cfg.outer_prefix_v6),
            },
        }
    }

    /// The inner flow key: a hash of the client address (when configured) and
    /// of the configured headers and cookies.
    ///
    /// An absent value is hashed as an empty attribute rather than skipped, so
    /// that "no `Authorization` header" and "an empty `Authorization` header"
    /// are one flow and not two, and a client cannot multiply its flows by
    /// leaving a header out.
    fn inner_key<'h, I>(&self, headers: I, ip: IpAddr) -> u64
    where
        I: Iterator<Item = (&'h [u8], &'h [u8])> + Clone,
    {
        let mut hasher = self.hasher.build_hasher();
        let mut attribute = |name: &str, values: &[&str]| {
            hasher.write(name.as_bytes());
            hasher.write_u8(0);
            if values.is_empty() {
                hasher.write_u8(0);
            } else {
                for value in values {
                    hasher.write(value.as_bytes());
                    hasher.write_u8(0);
                }
            }
        };

        if self.cfg.inner_include_ip {
            let ip = ip.to_string();
            attribute("client-ip", &[ip.as_str()]);
        }
        for name in &self.cfg.inner_headers {
            let values: Vec<&str> = values_of(headers.clone(), name)
                .filter_map(|value| std::str::from_utf8(value).ok())
                .collect();
            attribute(name, &values);
        }
        let cookies = collect_cookies(headers);
        for name in &self.cfg.inner_cookies {
            let value = cookies
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.as_str());
            let values: Vec<&str> = value.into_iter().collect();
            attribute(&format!("cookie:{name}"), &values);
        }
        hasher.finish()
    }

    /// The flow every request that cannot be told apart shares (D5).
    ///
    /// It is the key the overflow tables hand out and the key an unreadable
    /// peer gets, so a scheduler with no flow of its own can still queue a
    /// request somewhere it will be served fairly.
    pub(crate) fn overflow_flow() -> FlowRef {
        FlowRef {
            outer: OVERFLOW_OUTER,
            inner: INNER_OVERFLOW,
        }
    }
}

/// Every `name=value` pair of every `Cookie` header, in order.
///
/// Takes the headers as an iterator of borrowed slices so it reads the same
/// pairs whether they were decoded into owned `Vec`s or are still in the
/// `REQ_HEAD` payload; the `Cookie` values themselves are the only thing it
/// copies, because a cookie name is built from several pieces of its value.
fn collect_cookies<'h, I>(headers: I) -> Vec<(String, String)>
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

/// The mask of an IPv4 prefix, clamped to the family's width.
fn mask32(prefix: u8) -> u32 {
    let prefix = prefix.min(32);
    if prefix == 0 {
        0
    } else {
        u32::MAX << (32 - prefix)
    }
}

/// The mask of an IPv6 prefix, clamped to the family's width.
fn mask128(prefix: u8) -> u128 {
    let prefix = prefix.min(128);
    if prefix == 0 {
        0
    } else {
        u128::MAX << (128 - prefix)
    }
}
