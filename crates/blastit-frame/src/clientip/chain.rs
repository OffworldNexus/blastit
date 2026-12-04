use std::net::IpAddr;

use super::addr::normalize_ip;
use super::trusted::TrustedProxies;

/// The values of every instance of `name`, matched case-insensitively, in
/// arrival order.
///
/// The header pairs are taken as an iterator of borrowed slices so that a
/// decoded head (`&[(Vec<u8>, Vec<u8>)]`, mapped down to slices) and a head
/// still in its `REQ_HEAD` payload (`ReqHeadView::headers`) share this one
/// reader: the client-IP chain and the fair queue's inner key must see the same
/// sequence either way, or the scheduler would schedule one request as two
/// different clients depending on whether the head was decoded (D5).
pub fn values_of<'h, 'n, I>(headers: I, name: &'n str) -> impl Iterator<Item = &'h [u8]>
where
    I: Iterator<Item = (&'h [u8], &'h [u8])>,
{
    let name = name.as_bytes();
    headers.filter_map(move |(field, value)| {
        (field.len() == name.len() && field.eq_ignore_ascii_case(name)).then_some(value)
    })
}

/// `*` is trusted; a non-`*` peer is the client. Otherwise walk the chain from
/// the right, past the infrastructure, and take the first entry that is not
/// trusted.
///
/// The reference implementation takes `chain[0]` when every peer is trusted
/// (`*`). That is forgeable wherever the edge *appends* to a header the client
/// already sent — the leftmost entry is then the client's own invention — so
/// this takes the rightmost instead: whatever the closest hop added is the one
/// thing that hop cannot be lying about.
pub(super) fn select_client_ip(chain: &[IpAddr], trusted: &TrustedProxies) -> Option<IpAddr> {
    if trusted.is_any() {
        return chain.last().copied();
    }
    for ip in chain.iter().rev() {
        if !trusted.contains(ip) {
            return Some(*ip);
        }
    }
    chain.first().copied()
}

/// An IPv6 literal in a chain may be bracketed the way it is in a URL.
fn strip_brackets(item: &str) -> &str {
    item.strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(item)
}

/// One entry of a client-IP chain: a bare address, or an IPv6 literal in
/// brackets, and nothing else.
///
/// An entry that is anything else — `1.2.3.4:5678`, `example.com`, `unknown`, a
/// `Forwarded`-style `for=1.2.3.4` — is not a chain entry, and the whole header
/// is then ignored (see the module documentation): reading half of a value we
/// cannot read is how a forgery becomes an address. The reference
/// implementation's `forwarded_chain` parses its entries as addresses for the
/// same reason.
///
/// The *peer*, by contrast, arrives as an `ip:port` socket address and is read
/// with [`parse_addr`](crate::clientip::parse_addr): the two are different things and are spelled
/// differently on purpose.
pub(super) fn parse_chain_entry(item: &str) -> Option<IpAddr> {
    strip_brackets(item)
        .parse::<IpAddr>()
        .ok()
        .map(normalize_ip)
}
