use std::time::Duration;

use crate::config::Config;

/// The variable that tunes how much **CPU time** a stage-1 `entrypoint php`
/// probe child may spend (`ADR-0010` §3). A busy host or a cold page cache
/// stretches the probe's wall time without costing it CPU, so wall time is not
/// what this bounds.
pub(crate) const PROBE_TIMEOUT_VAR: &str = "BLASTIT_PROBE_TIMEOUT_MS";

/// Its default: `ADR-0010` §3's `5000` CPU ms (a healthy probe uses about 30).
pub(crate) const PROBE_TIMEOUT_DEFAULT: Duration = Duration::from_millis(5000);

/// The document member that carries the probe timeout across the `execve`.
///
/// `blastit-env` strips every `BLASTIT_*` variable from the stage-1 environment
/// (`ADR-0010` §3), so the knob is read here and travels in the configuration
/// document stage 0 writes — the same way `seccomp` and the warnings do.
pub(crate) const PROBE_TIMEOUT_MEMBER: &str = "php_probe_timeout_ms";

/// The optional document member that states the probe's **wall backstop** in
/// milliseconds.
///
/// Stage 0 never writes it from the environment: absent, stage 1 derives the
/// backstop from the CPU budget (`max(6 x budget, 30 s)`). It is the typed way a
/// hand-built stage-1 document (a lab test) bounds a probe that sleeps forever
/// without waiting 30 s.
pub(crate) const PROBE_WALL_MEMBER: &str = "php_probe_wall_ms";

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

/// Reads `BLASTIT_PROBE_TIMEOUT_MS`, the one place a probe's patience is
/// decided.
///
/// `None` when it is unset: the document then says nothing, and stage 1 uses
/// [`PROBE_TIMEOUT_DEFAULT`] — one number in one place either way. A value that
/// is not a positive whole number of milliseconds is refused while the operator
/// can still see the sentence.
pub(super) fn probe_timeout() -> Result<Option<Duration>, String> {
    let Some(text) = std::env::var_os(PROBE_TIMEOUT_VAR) else {
        return Ok(None);
    };
    let text = text.to_string_lossy();
    let millis: u64 = text.trim().parse().map_err(|_| {
        format!(
            "{PROBE_TIMEOUT_VAR}={text:?} is not a whole number of CPU milliseconds; set it to \
             e.g. 5000, or unset it for the default"
        )
    })?;
    if millis == 0 {
        return Err(format!(
            "{PROBE_TIMEOUT_VAR}=0 would kill every entrypoint php probe before it starts; set it \
             to e.g. 5000, or unset it for the default"
        ));
    }
    Ok(Some(Duration::from_millis(millis)))
}

/// The test-only rendezvous that gives `critical_php_embed`'s
/// inode-pin legs a deterministic window between stage 0's record and stage 1's
/// re-open.
///
/// This is a **test seam, not a setting**. It exists only in a
/// `debug_assertions` build — every `cargo test` binary — and the constant
/// itself does not exist in a release build, so a shipped artifact has no name
/// to read: `scripts/build-standalone.sh` measures that absence on the
/// packaged binary instead of trusting the gate.
///
/// It is read *here*, in the composition root, because the stage 0→1 `execve`
/// hands stage 1 an environment from which `blastit-env` has stripped every
/// `BLASTIT_*` variable (`R12`). The value therefore crosses the barrier in the
/// configuration document, exactly as [`PROBE_TIMEOUT_VAR`] does — and for the
/// same reason a route process never sees either name.
#[cfg(debug_assertions)]
pub(crate) const TEST_SWAP_POINT_VAR: &str = "BLASTIT_TEST_SWAP_POINT";

/// The debug-only fault seam that makes the live-reload boot
/// take a ladder row on purpose.
///
/// `BLASTIT_TEST_RELOAD_FAULT=open` makes stage 1's watcher construction fail
/// `EPERM`, so `critical_dev_reload` can witness "exactly one
/// `dev.reload.unavailable`, then serve" against real processes. Read here, in
/// the composition root, because `blastit-env` strips every `BLASTIT_*`
/// variable before stage 1 — it travels in the configuration document exactly
/// as [`TEST_SWAP_POINT_VAR`] does, and exists only in a `debug_assertions`
/// build.
#[cfg(debug_assertions)]
pub(crate) const TEST_RELOAD_FAULT_VAR: &str = "BLASTIT_TEST_RELOAD_FAULT";

/// The configuration document member [`TEST_RELOAD_FAULT_VAR`] travels under.
#[cfg(debug_assertions)]
pub(crate) const TEST_RELOAD_FAULT_MEMBER: &str = "test_reload_fault";

/// The configuration document member [`TEST_SWAP_POINT_VAR`] travels under.
///
/// Stage 1 reads it back (`stage1::read_config`) and pauses at
/// [`blastit_view_php::pinning::await_test_swap`]; a release build has neither constant,
/// so the member is never written and never honoured.
#[cfg(debug_assertions)]
pub(crate) const TEST_SWAP_POINT_MEMBER: &str = "test_swap_point";

/// The configuration document stage 1 boots from, with the probe timeout — and,
/// in a debug build, the test-only swap point — folded in.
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
    // A path a test owns, carried across the `execve` for the same
    // reason the probe timeout is. Compiled out of every release build, so the
    // variable cannot name anything a shipped binary would act on.
    #[cfg(debug_assertions)]
    if let Some(point) = std::env::var_os(TEST_SWAP_POINT_VAR)
        && let Some(object) = value.as_object_mut()
    {
        object.insert(
            TEST_SWAP_POINT_MEMBER.to_string(),
            serde_json::Value::from(point.to_string_lossy().into_owned()),
        );
    }
    // The reload ladder's fault seam, carried the same way and
    // compiled out of every release build.
    #[cfg(debug_assertions)]
    if let Some(fault) = std::env::var_os(TEST_RELOAD_FAULT_VAR)
        && let Some(object) = value.as_object_mut()
    {
        object.insert(
            TEST_RELOAD_FAULT_MEMBER.to_string(),
            serde_json::Value::from(fault.to_string_lossy().into_owned()),
        );
    }
    Ok(value)
}
