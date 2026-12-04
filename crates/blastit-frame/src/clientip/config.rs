use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use super::addr::parse_addr;
use super::chain::{parse_chain_entry, select_client_ip, values_of};
use super::error::ClientIpError;
use super::trusted::TrustedProxies;

/// Which address a [`ClientIp`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ClientIpSource {
    /// The socket peer: nothing else was believable.
    Peer,
    /// A trusted peer's client-IP header named it.
    Header,
}

/// Who made a request, and on what grounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientIp {
    ip: IpAddr,
    source: ClientIpSource,
}

impl ClientIp {
    /// The address, normalised: IPv4-mapped IPv6 is IPv4.
    pub fn ip(self) -> IpAddr {
        self.ip
    }

    /// Where the address came from.
    pub fn source(self) -> ClientIpSource {
        self.source
    }

    /// Whether a trusted client-IP header named it.
    pub fn is_forwarded(self) -> bool {
        self.source == ClientIpSource::Header
    }

    /// What the app sees in `REMOTE_ADDR`: the address, and nothing else.
    ///
    /// A bare IP — normalised, so an IPv4-mapped IPv6 address is the IPv4 one,
    /// and without a port, brackets or zone. CGI and PEP 3333 make
    /// `REMOTE_ADDR` the *address*; the port belongs in `REMOTE_PORT`, and the
    /// connection's is in [`crate::ReqHead::peer_addr`].
    pub fn remote_addr(self) -> String {
        self.ip.to_string()
    }
}

/// How to read the client address out of a request (D5).
///
/// The [`Default`] is `BLASTIT_CLIENT_IP_HEADER=x-forwarded-for` and
/// `BLASTIT_TRUSTED_PROXIES=127.0.0.1,::1`: the header is believed only when
/// the request comes from the same machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientIpConfig {
    /// `BLASTIT_CLIENT_IP_HEADER`: the header to read the chain from, matched
    /// case-insensitively.
    pub header: String,
    /// `BLASTIT_TRUSTED_PROXIES`: the peers whose header may be believed.
    pub trusted: TrustedProxies,
}

impl Default for ClientIpConfig {
    fn default() -> Self {
        // §8.2's defaults, spelled out rather than parsed: a default that can
        // fail to build is a default that can panic on startup.
        Self {
            header: "x-forwarded-for".to_string(),
            trusted: TrustedProxies {
                always: false,
                hosts: vec![
                    IpAddr::V4(Ipv4Addr::LOCALHOST),
                    IpAddr::V6(Ipv6Addr::LOCALHOST),
                ],
                nets: Vec::new(),
            },
        }
    }
}

impl ClientIpConfig {
    /// The documented configuration, checked.
    ///
    /// # Errors
    ///
    /// [`ClientIpError::Header`] when `header` is not a header name, and
    /// whatever [`TrustedProxies::parse`] reports.
    pub fn new<S: AsRef<str>>(header: &str, trusted: &[S]) -> Result<Self, ClientIpError> {
        let header = header.trim();
        if !is_header_name(header) {
            return Err(ClientIpError::Header {
                value: header.to_string(),
            });
        }
        Ok(Self {
            header: header.to_ascii_lowercase(),
            trusted: TrustedProxies::parse(trusted)?,
        })
    }

    /// Resolve the client address of one request.
    ///
    /// `peer` is the raw socket peer ([`crate::ReqHead::peer_addr`]) and
    /// `headers` the request's headers as they arrived. `None` means the peer
    /// could not be read as an address at all, which is the only case with
    /// nothing to key a flow on; callers fall back to the peer string for
    /// logging.
    pub fn resolve(&self, peer: &str, headers: &[(Vec<u8>, Vec<u8>)]) -> Option<ClientIp> {
        self.resolve_iter(
            peer,
            headers
                .iter()
                .map(|(name, value)| (name.as_slice(), value.as_slice())),
        )
    }

    /// The same resolution over headers that have not been decoded.
    ///
    /// The scheduler reads a request head straight out of its `REQ_HEAD`
    /// payload instead of decoding it into owned `Vec`s, so the headers arrive
    /// as an iterator of borrowed slices rather than a slice of pairs. Both this
    /// and [`ClientIpConfig::resolve`] funnel into `chain_iter`, so one request
    /// cannot resolve to two
    /// different addresses depending on which path read it (D5).
    pub fn resolve_iter<'h, I>(&self, peer: &str, headers: I) -> Option<ClientIp>
    where
        I: Iterator<Item = (&'h [u8], &'h [u8])>,
    {
        let peer_ip = parse_addr(peer)?;
        if !self.trusted.contains(&peer_ip) {
            return Some(ClientIp {
                ip: peer_ip,
                source: ClientIpSource::Peer,
            });
        }
        // One unparsable entry: believe nothing in this request's header.
        let chain = self.chain_iter(headers).unwrap_or_default();
        match select_client_ip(&chain, &self.trusted) {
            Some(ip) => Some(ClientIp {
                ip,
                source: ClientIpSource::Header,
            }),
            // No header, an empty one, or one that named nothing: the peer.
            None => Some(ClientIp {
                ip: peer_ip,
                source: ClientIpSource::Peer,
            }),
        }
    }

    /// The candidate addresses in this request's client-IP header, in the order
    /// they arrived.
    ///
    /// `None` — "do not believe any of this" — when any entry is not a chain
    /// entry (see [`parse_chain_entry`]).
    fn chain_iter<'h, I>(&self, headers: I) -> Option<Vec<IpAddr>>
    where
        I: Iterator<Item = (&'h [u8], &'h [u8])>,
    {
        let mut chain = Vec::new();
        for value in values_of(headers, &self.header) {
            let Ok(value) = std::str::from_utf8(value) else {
                return None;
            };
            for item in value.split(',') {
                let item = item.trim();
                if item.is_empty() {
                    continue;
                }
                chain.push(parse_chain_entry(item)?);
            }
        }
        Some(chain)
    }
}

/// Whether `name` can be a header field name on the wire (§3.1: an HTTP token).
///
/// The same check serves a cookie name, which is a token too (RFC 6265): the
/// fair queue's `BLASTIT_FQ_INNER_HEADERS` and `BLASTIT_FQ_INNER_COOKIES` are
/// lists of these, so init can reject a name that could never match a request
/// instead of hashing a name nothing will ever send.
pub fn is_header_name(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}
