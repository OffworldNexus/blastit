//! One client-IP resolver, for fair queuing and for `REMOTE_ADDR` (D5).
//!
//! Both the front end (which fills in `REQ_HEAD.remote_addr`, the value the app
//! sees as `REMOTE_ADDR`) and the scheduler (which keys the fair queue's flows
//! on the client address) need the same answer to "who is this?", and they must
//! agree: a request that is scheduled as one client and logged as another is a
//! bug either way. So the rule lives here, once.
//!
//! # The rule
//!
//! * The **raw socket peer** — [`crate::ReqHead::peer_addr`], never a header —
//!   decides whether anything in the request may be believed.
//! * A peer outside [`ClientIpConfig::trusted`] is the client. Its
//!   [`ClientIpConfig::header`] is not read at all, so a client that can reach
//!   the front end directly cannot forge an address.
//! * A trusted peer's header values are read as one chain, in the order they
//!   arrived, and walked from the right: the first entry that is itself
//!   untrusted is the client. The rightmost entry is the one the closest
//!   proxy appended, so the walk skips our own infrastructure and stops at the
//!   first address it did not add.
//! * If *every* entry is trusted, the leftmost is taken: nothing in the chain
//!   is more plausible than anything else, and that is what the reference
//!   implementation does.
//! * `*` in [`ClientIpConfig::trusted`] means every peer is trusted. There the
//!   **rightmost** entry is taken, and that is a deliberate difference from the
//!   reference implementation (see [`ClientIpConfig::trusted`]).
//! * One unparsable entry makes the whole header ignored: the peer is used
//!   instead. Nothing falls through to another header, because "read every
//!   plausible header until one parses" is a forgery amplifier, not a
//!   fallback. An *empty* entry (`,,`) is skipped the way a list's noise is.
//!   An entry is a bare address or a bracketed one — a chain entry is an
//!   address, so `1.2.3.4:5678` is unparsable, exactly as the reference
//!   implementation's `forwarded_chain` treats it, and the header is ignored.
//! * IPv4-mapped IPv6 addresses (`::ffff:203.0.113.7`) are normalised to IPv4,
//!   so a client that arrives as a mapped address is not a second client.
//!
//! # What the app sees
//!
//! The resolved address is `REMOTE_ADDR`, and CGI and PEP 3333 make that the
//! *address*: a bare IP, normalised, with no port, brackets or zone
//! ([`ClientIp::remote_addr`]). The socket address the request arrived on keeps
//! its `ip:port` shape in [`crate::ReqHead::peer_addr`], which is where the port
//! the app sees as `REMOTE_PORT` comes from.

mod addr;
mod chain;
mod config;
mod error;
mod trusted;

pub use self::addr::{normalize_ip, parse_addr, parse_port, peer_address};
pub use self::chain::values_of;
pub use self::config::{ClientIp, ClientIpConfig, ClientIpSource, is_header_name};
pub use self::error::ClientIpError;
pub use self::trusted::TrustedProxies;
