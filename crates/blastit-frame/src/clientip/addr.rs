use std::net::IpAddr;

/// An `ip`, an `ip:port`, or a bracketed IPv6 with or without a port.
///
/// A port that is not a port (`1.2.3.4:70000`, `[::1]:x`) makes the whole thing
/// unreadable: reading the address out of something we cannot read is how a
/// value nobody can vouch for becomes a trusted one, and it is the same reason
/// an unparsable chain entry ignores the whole header.
///
/// An IPv6 scope (`fe80::1%eth0`) is dropped, with the brackets: a zone names an
/// interface *of the machine that has it*, not part of the address, and
/// `REMOTE_ADDR` is the address alone.
pub fn parse_addr(text: &str) -> Option<IpAddr> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let (host, port) = split_port(text);
    if let Some(port) = port
        && port.parse::<u16>().is_err()
    {
        return None;
    }
    strip_zone(host).parse::<IpAddr>().ok().map(normalize_ip)
}

/// The port of an `ip:port` string, when it has one.
///
/// The same spelling [`parse_addr`] reads — a bare `ip:port`, or a bracketed
/// IPv6 literal with one (`[::1]:8080`) — because the two are always read
/// together: this is the port CGI puts in `REMOTE_PORT` while the address goes
/// in `REMOTE_ADDR`. `None` when the text carries no port, when the port is `0`
/// — a socket that arrived from port zero is not a connection anyone made, and
/// `REMOTE_PORT=0` would be a number an app would take for a port — and when the
/// text is no address at all: a port is the port *of* an address, and
/// `localhost:80` has neither.
pub fn parse_port(text: &str) -> Option<u16> {
    let text = text.trim();
    parse_addr(text)?;
    split_port(text).1?.parse().ok().filter(|port| *port != 0)
}

/// A socket peer as `REMOTE_ADDR` spells one: its address, and nothing else.
///
/// `ip:port` becomes the bare IP, and a peer that is not an address at all (a
/// socket with no name) is returned exactly as it arrived: a front end that
/// cannot read its peer has no address to report, and an empty value would be a
/// lie about a connection that is there.
pub fn peer_address(peer: &str) -> String {
    parse_addr(peer).map_or_else(|| peer.to_string(), |ip| ip.to_string())
}

/// Splits an address string into its host and its port, if it has one.
///
/// An IPv6 literal is bracketed when a port follows it, exactly as a URL writes
/// one, so the brackets and what is inside them are the host; anything after
/// `]:` is the port. A bare address may hold several colons (`2001:db8::1`) and
/// no port, so the text is only read as `host:port` when what follows the colon
/// is a number.
fn split_port(text: &str) -> (&str, Option<&str>) {
    if let Some(rest) = text.strip_prefix('[') {
        return match rest.split_once(']') {
            Some((host, tail)) => (host, tail.strip_prefix(':')),
            // An unterminated bracket is not a host.
            None => ("", None),
        };
    }
    match text.split_once(':') {
        Some((host, port)) if port.parse::<u16>().is_ok() => (host, Some(port)),
        _ => (text, None),
    }
}

/// An address without its IPv6 zone (`fe80::1%eth0` → `fe80::1`).
fn strip_zone(text: &str) -> &str {
    match text.split_once('%') {
        Some((host, _zone)) => host,
        None => text,
    }
}

/// IPv4-mapped IPv6 becomes IPv4, so one client is one client.
pub fn normalize_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
        IpAddr::V4(_) => ip,
    }
}
