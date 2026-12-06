use std::time::Duration;

use crate::config::Config;

/// The variable that sets how long an `entrypoint php` or `entrypoint node` boot
/// probe may take to load its entry, in milliseconds of clock time (`ADR-0010` §3,
/// `ADR-0018` point 5).
pub(crate) const PROBE_TIMEOUT_VAR: &str = "BLASTIT_PROBE_TIMEOUT_MS";

/// Its default is the one `blastit-sys` owns, where the refusal quotes it too.
pub(crate) use blastit_sys::PROBE_TIMEOUT_DEFAULT;

/// The document member that carries the probe limit across the `execve`.
///
/// `blastit-env` strips every `BLASTIT_*` variable from the stage-1 environment
/// (`ADR-0010` §3), so the knob is read here and travels in the configuration
/// document stage 0 writes, the same way `seccomp` and the warnings do.
pub(crate) const PROBE_TIMEOUT_MEMBER: &str = "probe_timeout_ms";

/// The document member that carries the stage-1 **program prefix** across the
/// `execve` (design §4.6 step 6).
///
/// A reload cycle re-execs the program this image was started with — the
/// standalone binary for a container, `python -I -m blastit` for a wheel — and
/// that is a stage-0 fact: only stage 0 chose `Host::stage1()`. It travels in
/// the configuration document rather than in the environment for the same
/// reason the probe timeout does: every `BLASTIT_*` variable is stripped from a
/// view, and a token in the environment would be exactly the leak the strip
/// exists to prevent. `None` (stage 1's fallback) is `/proc/self/cmdline` up to
/// the first `--stage=1` token.
pub(crate) const RESTART_MEMBER: &str = "restart";

/// Reads `BLASTIT_PROBE_TIMEOUT_MS`, the one place a probe's patience is decided.
///
/// `None` when it is unset: the document then says nothing, and stage 1 uses
/// [`PROBE_TIMEOUT_DEFAULT`]. A value that is not a positive whole number of
/// milliseconds is refused while the operator can still see the sentence.
pub(super) fn probe_timeout() -> Result<Option<Duration>, String> {
    let Some(text) = std::env::var_os(PROBE_TIMEOUT_VAR) else {
        return Ok(None);
    };
    let text = text.to_string_lossy();
    let millis: u64 = text.trim().parse().map_err(|_| {
        format!(
            "{PROBE_TIMEOUT_VAR}={text:?} is not a whole number of milliseconds; set it to e.g. \
             120000, or unset it for the default"
        )
    })?;
    if millis == 0 {
        return Err(format!(
            "{PROBE_TIMEOUT_VAR}=0 would stop every entrypoint php and node probe before it \
             starts; set it to e.g. 120000, or unset it for the default"
        ));
    }
    Ok(Some(Duration::from_millis(millis)))
}

/// The configuration document stage 1 boots from, with the probe timeout folded
/// in.
///
/// # Errors
///
/// [`probe_timeout`]'s refusal for a `BLASTIT_PROBE_TIMEOUT_MS` that is not a
/// positive whole number of milliseconds.
pub(super) fn config_document(config: &Config) -> Result<serde_json::Value, String> {
    let mut value = config.to_json();
    if let Some(timeout) = probe_timeout()?
        && let Some(object) = value.as_object_mut()
    {
        let millis = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
        object.insert(
            PROBE_TIMEOUT_MEMBER.to_string(),
            serde_json::Value::from(millis),
        );
    }
    Ok(value)
}
