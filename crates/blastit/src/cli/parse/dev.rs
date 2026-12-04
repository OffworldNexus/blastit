//! `blastit dev`'s arguments (`R2`), and the one environment fallback they read.

use std::net::IpAddr;
use std::path::PathBuf;

use super::{Subcommand, parse_host};
use crate::cli::DevOptions;

/// Parses and validates `blastit dev`'s arguments (`R2`).
///
/// # Errors
///
/// A one-line message naming the argument and the fix. Every rejection is a
/// CLI failure (`exit 1`, the status the protected CLI matrix pins) with
/// nothing on stdout.
pub(in crate::cli) fn parse_dev(arguments: &[String]) -> Result<Subcommand<DevOptions>, String> {
    let mut port = None;
    let mut host = None;
    let mut learn = false;
    let mut no_reload = false;
    let mut random_source = None;
    let mut index = 0;
    while index < arguments.len() {
        let argument = &arguments[index];
        index += 1;
        match argument.as_str() {
            "-h" | "--help" => return Ok(Subcommand::Help),
            "--learn" => learn = true,
            "--no-reload" => no_reload = true,
            "--random-source" => {
                let value = arguments
                    .get(index)
                    .ok_or_else(|| "`--random-source` wants a path".to_string())?;
                index += 1;
                random_source = Some(PathBuf::from(value));
            }
            "--manifest" => {
                return Err(format!(
                    "`--manifest` is not accepted: put `Blastfile` in the working \
                     directory, or set {}",
                    crate::config::MANIFEST_ENV
                ));
            }
            "--preset" => {
                return Err(
                    "`--preset` is only for `blastit` (production); `blastit dev` \
                     ignores BLASTIT_PRESET"
                        .to_string(),
                );
            }
            "--port" => {
                let value = arguments
                    .get(index)
                    .ok_or_else(|| "`--port` wants a value from 1 to 65535".to_string())?;
                index += 1;
                port = Some(parse_port(value)?);
            }
            "--host" => {
                let value = arguments
                    .get(index)
                    .ok_or_else(|| "`--host` wants an IP address".to_string())?;
                index += 1;
                host = Some(parse_host(value)?);
            }
            other => {
                if let Some(value) = other.strip_prefix("--port=") {
                    port = Some(parse_port(value)?);
                } else if let Some(value) = other.strip_prefix("--host=") {
                    host = Some(parse_host(value)?);
                } else if let Some(value) = other.strip_prefix("--random-source=") {
                    random_source = Some(PathBuf::from(value));
                } else if other.starts_with('-') {
                    return Err(format!(
                        "unknown argument `{other}` — run 'blastit dev --help'"
                    ));
                } else {
                    return Err(format!(
                        "unknown subcommand '{other}' — run 'blastit dev --help'"
                    ));
                }
            }
        }
    }
    Ok(Subcommand::Run(DevOptions {
        port: match port {
            Some(port) => port,
            None => port_from_env()?,
        },
        host: host.unwrap_or(IpAddr::from([127, 0, 0, 1])),
        learn,
        no_reload,
        random_source: random_source
            .unwrap_or_else(|| PathBuf::from(crate::dev_learn::RANDOM_SOURCE)),
    }))
}

/// A `--port` / `PORT` value: `1..=65535` (`R2`).
fn parse_port(value: &str) -> Result<u16, String> {
    let port: u16 = value
        .trim()
        .parse()
        .map_err(|_| format!("`--port` wants a whole number from 1 to 65535, not `{value}`"))?;
    if port == 0 {
        return Err("`--port` wants a whole number from 1 to 65535, not `0`".to_string());
    }
    Ok(port)
}

/// `PORT` when neither `--port` nor its environment spelling is absent (`R2`).
fn port_from_env() -> Result<u16, String> {
    match std::env::var("PORT") {
        Ok(value) => parse_port(&value).map_err(|reason| format!("PORT: {reason}")),
        Err(std::env::VarError::NotPresent) => Ok(8080),
        Err(std::env::VarError::NotUnicode(_)) => Err("PORT: the value is not valid UTF-8".into()),
    }
}
