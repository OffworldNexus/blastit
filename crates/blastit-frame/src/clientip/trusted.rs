use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use super::addr::normalize_ip;
use super::error::ClientIpError;

/// A list of peers whose client-IP header may be believed.
///
/// Entries are IP addresses, CIDR networks (`10.0.0.0/8`) or the single entry
/// `*`, which trusts every peer. Anything else — including `127.0.0.1:8080`,
/// where a port and a network are confused — is an error, because a trusted
/// proxy list that quietly drops what it cannot read is a list that trusts
/// nothing when the operator meant it to trust something.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TrustedProxies {
    /// `*`: every peer is trusted.
    pub(super) always: bool,
    /// Exact addresses.
    pub(super) hosts: Vec<IpAddr>,
    /// Networks, as `(network, prefix length)`.
    pub(super) nets: Vec<(IpAddr, u8)>,
}

impl TrustedProxies {
    /// An empty list: no peer's header is believed.
    pub fn none() -> Self {
        Self::default()
    }

    /// `*`: every peer's header is believed.
    pub fn any() -> Self {
        Self {
            always: true,
            hosts: Vec::new(),
            nets: Vec::new(),
        }
    }

    /// Read a list of IPs, CIDRs and `*`.
    ///
    /// # Errors
    ///
    /// [`ClientIpError::Proxy`] for an entry that is not an IP, a CIDR or `*`.
    pub fn parse<S: AsRef<str>>(values: &[S]) -> Result<Self, ClientIpError> {
        let mut trusted = Self::default();
        for value in values {
            let value = value.as_ref().trim();
            if value.is_empty() {
                // An empty element of a list is noise, not a network.
                continue;
            }
            if value == "*" {
                return Ok(Self::any());
            }
            match value.split_once('/') {
                Some((host, prefix)) => {
                    let host = host.trim();
                    let ip = host.parse::<IpAddr>().map_err(|_| ClientIpError::Proxy {
                        value: value.to_string(),
                        reason: "the network is not an IP address".to_string(),
                    })?;
                    let prefix = prefix
                        .trim()
                        .parse::<u8>()
                        .map_err(|_| ClientIpError::Proxy {
                            value: value.to_string(),
                            reason: "the prefix length is not a number".to_string(),
                        })?;
                    if usize::from(prefix) > bits_of(ip) {
                        return Err(ClientIpError::Proxy {
                            value: value.to_string(),
                            reason: format!("a /{prefix} is longer than an address"),
                        });
                    }
                    trusted.nets.push((normalize_ip(ip), prefix));
                }
                None => {
                    let ip = value.parse::<IpAddr>().map_err(|_| ClientIpError::Proxy {
                        value: value.to_string(),
                        reason: if value.contains(':') {
                            "expected an IP address or a CIDR, not an address and a port"
                                .to_string()
                        } else {
                            "not an IP address or a CIDR".to_string()
                        },
                    })?;
                    trusted.hosts.push(normalize_ip(ip));
                }
            }
        }
        Ok(trusted)
    }

    /// Whether every peer is trusted (`*`).
    pub fn is_any(&self) -> bool {
        self.always
    }

    /// Whether `ip` may say who the client is.
    pub fn contains(&self, ip: &IpAddr) -> bool {
        let ip = normalize_ip(*ip);
        if self.always {
            return true;
        }
        if self.hosts.contains(&ip) {
            return true;
        }
        self.nets
            .iter()
            .any(|(net, prefix)| in_network(&ip, net, *prefix))
    }
}

/// How many bits an address of this family has.
const fn bits_of(ip: IpAddr) -> usize {
    match ip {
        IpAddr::V4(_) => 32,
        IpAddr::V6(_) => 128,
    }
}

/// Whether `ip` is inside `net/prefix`. Addresses of different families are
/// never in one network.
fn in_network(ip: &IpAddr, net: &IpAddr, prefix: u8) -> bool {
    match (ip, net) {
        (IpAddr::V4(ip), IpAddr::V4(net)) => masked_v4(*ip, prefix) == masked_v4(*net, prefix),
        (IpAddr::V6(ip), IpAddr::V6(net)) => masked_v6(*ip, prefix) == masked_v6(*net, prefix),
        _ => false,
    }
}

fn masked_v4(ip: Ipv4Addr, prefix: u8) -> u32 {
    let prefix = prefix.min(32);
    let mask = if prefix == 0 {
        0
    } else {
        u32::MAX << (32 - prefix)
    };
    u32::from(ip) & mask
}

fn masked_v6(ip: Ipv6Addr, prefix: u8) -> u128 {
    let prefix = prefix.min(128);
    let mask = if prefix == 0 {
        0
    } else {
        u128::MAX << (128 - prefix)
    };
    u128::from(ip) & mask
}
