//! The client-IP header and the trusted peers behind it (§8.2, D5).

use super::ConfigError;
use super::parse::{parse_client_ip_header, parse_trusted_proxies};

/// The client-IP settings of §8.2 (D5): the header, and the peers whose header
/// may be believed.
///
/// `BLASTIT_TRUST_FORWARDED`, the variable this replaced, is refused by
/// [`super::env`] before anything reaches this function, so there is no legacy
/// branch here. A value that is not a header name or a peer list is refused by
/// its parser, and the error names the variable.
pub(super) fn client_ip_settings(
    header: Option<String>,
    trusted: Option<String>,
    default_header: &str,
    default_trusted: &[String],
) -> Result<(String, Vec<String>), ConfigError> {
    let header = match header {
        Some(value) => parse_client_ip_header(&value)?,
        None => default_header.to_string(),
    };
    let trusted = match trusted {
        Some(value) => parse_trusted_proxies(&value)?,
        None => default_trusted.to_vec(),
    };
    Ok((header, trusted))
}
