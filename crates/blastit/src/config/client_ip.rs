//! The client-IP header and the trusted peers behind it (§8.2, D5).

use super::ConfigError;
use super::parse::{parse_bool, parse_client_ip_header, parse_trusted_proxies};
use super::types::Warning;

/// The client-IP settings of §8.2 (D5): the header, the peers whose header may
/// be believed, and what to warn about.
///
/// `BLASTIT_TRUST_FORWARDED` is the deprecated predecessor of
/// `BLASTIT_TRUSTED_PROXIES`, and it is still read so that an existing
/// deployment keeps working: `0` means no peer is trusted, and `1` means every
/// peer is (`*`), which is exactly what it used to mean — the last entry of
/// anybody's `X-Forwarded-For`. Either way the operator is told to move on, and
/// a `BLASTIT_TRUSTED_PROXIES` that is also set wins, with a warning saying so.
///
/// No warning is reported here for a value that is not a boolean at all:
/// `parse_bool` rejects it and the error names the variable.
pub(super) fn client_ip_settings(
    header: Option<String>,
    trusted: Option<String>,
    legacy: Option<String>,
    default_header: &str,
    default_trusted: &[String],
) -> Result<(String, Vec<String>, Vec<Warning>), ConfigError> {
    let header = match header {
        Some(value) => parse_client_ip_header(&value)?,
        None => default_header.to_string(),
    };
    let mut warnings = Vec::new();
    let trusted = match trusted {
        Some(value) => {
            if legacy.is_some() {
                warnings.push(Warning::TrustForwardedIgnored);
            }
            parse_trusted_proxies(&value)?
        }
        None => match legacy {
            Some(value) => {
                let trust = parse_bool("BLASTIT_TRUST_FORWARDED", &value)?;
                warnings.push(if trust {
                    Warning::TrustForwardedAny
                } else {
                    Warning::TrustForwardedNone
                });
                if trust {
                    vec!["*".to_string()]
                } else {
                    Vec::new()
                }
            }
            None => default_trusted.to_vec(),
        },
    };
    Ok((header, trusted, warnings))
}
