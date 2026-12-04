//! `blastit check`'s arguments (`R3`): its flags, and the `--` split that hands the rest to `pytest`.

use super::Subcommand;
use crate::cli::CheckOptions;

/// Parses and validates `blastit check` / `blastit test` (`R3`).
///
/// The split on `--` happens first: everything after it belongs to `pytest`,
/// and the two flags that would hijack the harness are refused by name.
///
/// # Errors
///
/// A one-line message naming the argument and the fix. Every rejection is
/// `exit 2` with nothing on stdout.
pub(in crate::cli) fn parse_check(
    arguments: &[String],
) -> Result<Subcommand<CheckOptions>, String> {
    let (flags, forwarded) = match arguments.iter().position(|argument| argument == "--") {
        Some(index) => (&arguments[..index], &arguments[index + 1..]),
        None => (arguments, &[][..]),
    };
    for argument in forwarded {
        if argument == "--blastit-manifest" || argument.starts_with("--blastit-manifest=") {
            return Err(format!(
                "pytest arguments must not include `--blastit-manifest`: set \
                 {} or put `Blastfile` in the working directory",
                crate::config::MANIFEST_ENV
            ));
        }
        if argument == "--blastit-live-server" || argument.starts_with("--blastit-live-server=") {
            return Err(
                "pytest arguments must not include `--blastit-live-server`: `blastit check` \
                 provides the server"
                    .to_string(),
            );
        }
    }
    let mut options = CheckOptions {
        json: false,
        learn: false,
        dry_run: false,
        pytest_args: forwarded.to_vec(),
    };
    for argument in flags {
        match argument.as_str() {
            "-h" | "--help" => return Ok(Subcommand::Help),
            "--json" => options.json = true,
            "--learn" => options.learn = true,
            "--dry-run" => options.dry_run = true,
            "--manifest" => {
                return Err(format!(
                    "`--manifest` is not accepted: put `Blastfile` in the working \
                     directory, or set {}",
                    crate::config::MANIFEST_ENV
                ));
            }
            "--preset" => {
                return Err(
                    "`--preset` is only for `blastit` (production); `blastit check` \
                     ignores BLASTIT_PRESET"
                        .to_string(),
                );
            }
            other => {
                return Err(format!(
                    "unknown argument `{other}` — run 'blastit check --help'"
                ));
            }
        }
    }
    if options.dry_run && !options.learn {
        return Err("`--dry-run` is only valid with `--learn`".to_string());
    }
    Ok(Subcommand::Run(options))
}
