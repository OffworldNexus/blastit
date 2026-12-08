//! The one place the process environment is read (§4, §5).

use std::collections::BTreeMap;
use std::path::PathBuf;

use blastit_events::Level;
use blastit_scheduler::FirstViewBound;

use super::client_ip::client_ip_settings;
use super::manifest_io::{manifest_dir, manifest_path, manifest_wiring};
use super::parse::{
    parse_bool, parse_duration, parse_i32, parse_immortalize, parse_percent, parse_size,
    parse_size_usize, parse_u16, parse_u32, parse_u64, parse_usize, split_list,
};
use super::preset::{PresetChoice, PresetPolicy, Settings, preset_choice};
use super::settings::Config;
use super::types::{LogFormat, SpawnMode, Warning};
use super::{ConfigError, invalid};

/// Which command is reading the configuration (`ADR-0005`, `R2`, `R3`, `R8`,
/// `R10`). It decides the log default, whether `BLASTIT_PRESET` is read, and
/// whether the development-only `BLASTIT_PHP_SHIM_DIR` is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BootMode {
    Production,
    Dev,
    Check,
}

/// What the command line says on top of the environment (`cli-ux.md` §4.5).
///
/// The root builds it from `-q`/`-v` and passes it in. It is applied after
/// `BLASTIT_LOG_LEVEL`, so the flag wins in both directions, and it is never written
/// back into the environment: a child process sees exactly what the user set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Overrides {
    /// The minimum level the command line asks for: `warn` for `-q`, `debug` for `-v`.
    pub log_level: Option<Level>,
}

impl Config {
    /// Production `blastit`: the process environment's configuration, with the
    /// production log default (`json`) and `BLASTIT_PRESET` honoured (`R10`).
    ///
    /// # Errors
    ///
    /// [`ConfigError`] for a variable that does not parse, a manifest name this
    /// build does not know, a `BLASTIT_SECCOMP=0` that a preset forbids, and a
    /// `BLASTIT_TRUST_FORWARDED` that is set at all.
    pub fn from_env(preset: Option<&str>, overrides: Overrides) -> Result<Self, ConfigError> {
        Self::from_boot(preset, BootMode::Production, overrides)
    }

    /// `blastit dev`: the configuration for the unprivileged single-UID
    /// simulation (`R2`).
    ///
    /// Identical to a production read except in the ways `dev` promises:
    /// `BLASTIT_LOG_FORMAT` defaults to `pretty`, `BLASTIT_PRESET` is never read
    /// (no preset, no override warnings, and no `BLASTIT_SECCOMP=0`-under-a-preset
    /// abort, `ADR-0005`), and `BLASTIT_PHP_SHIM_DIR` is honoured (`R8`).
    ///
    /// # Errors
    ///
    /// The [`ConfigError`]s [`Config::from_env`] reports, except for
    /// `BLASTIT_PRESET`.
    pub fn for_dev(overrides: Overrides) -> Result<Self, ConfigError> {
        Self::from_boot(None, BootMode::Dev, overrides)
    }

    /// `blastit check` and its exact alias `blastit test` (`R3`).
    ///
    /// The same contract as [`Config::for_dev`]: `pretty` by default, an exported
    /// `BLASTIT_PRESET` is ignored so a CI run audits the manifest in front of it
    /// rather than a deployment preset (`ADR-0005`), and `BLASTIT_PHP_SHIM_DIR` is
    /// honoured.
    ///
    /// # Errors
    ///
    /// The [`ConfigError`]s [`Config::from_env`] reports, except for
    /// `BLASTIT_PRESET`.
    pub fn for_check(overrides: Overrides) -> Result<Self, ConfigError> {
        Self::from_boot(None, BootMode::Check, overrides)
    }

    // Each field is read from its own variable and may fail on its own, so a
    // single struct literal would have to nest every error path inside it.
    #[allow(clippy::field_reassign_with_default)]
    fn from_boot(
        preset: Option<&str>,
        mode: BootMode,
        overrides: Overrides,
    ) -> Result<Self, ConfigError> {
        refuse_retired_trust_forwarded()?;
        let (default_log_format, policy) = match mode {
            BootMode::Production => (LogFormat::Json, PresetPolicy::Env),
            BootMode::Dev | BootMode::Check => (LogFormat::Pretty, PresetPolicy::IgnoreEnv),
        };
        let (chosen, preset_warnings) = preset_choice(preset, policy)?;
        let settings = Settings { preset: chosen };
        let mut config = Self::default();
        config.log_format = default_log_format;
        config.production = matches!(mode, BootMode::Production);
        // Only `blastit dev` waits for a first view however long it takes (a
        // compile); production and `check` keep the bound (`FirstViewBound`).
        config.first_view_bound = match mode {
            BootMode::Dev => FirstViewBound::Unbounded,
            BootMode::Production | BootMode::Check => FirstViewBound::Bounded,
        };
        config.manifest = manifest_path()?;
        config.manifest_dir = manifest_dir(&config.manifest);
        config.port = settings
            .get("PORT")?
            .map_or(Ok(config.port), |value| parse_u16("PORT", &value))?;
        config.server_port = match settings.get("SERVER_PORT")? {
            Some(value) => parse_u16("SERVER_PORT", &value)?,
            None => config.port,
        };
        // R7/R9: the manifest's `app`/`preload` are fallbacks beneath a *set*
        // environment variable, and a set-but-empty variable wins. The file is
        // read only for the values the environment leaves open; the full
        // manifest is parsed again by the stage that boots the server.
        let app_from_env = std::env::var_os("BLASTIT_APP").is_some();
        let preload_from_env = std::env::var_os("BLASTIT_PRELOAD").is_some();
        let (manifest_app, manifest_preload) = if app_from_env && preload_from_env {
            (None, Vec::new())
        } else {
            manifest_wiring(&config.manifest)?
        };
        config.app = match settings.get("BLASTIT_APP")? {
            Some(value) if value.is_empty() => {
                return Err(invalid(
                    "BLASTIT_APP",
                    "must be `module:attribute`".to_string(),
                ));
            }
            Some(value) => Some(value),
            None => manifest_app,
        };
        config.preload = match settings.get("BLASTIT_PRELOAD")? {
            Some(value) => split_list(&value),
            None => manifest_preload,
        };
        // `ADR-0010` §3: the backend override is read here, in the composition
        // root, and *only* here — stage 0's discovery runs before
        // `blastit_env::build_from_process` strips every `BLASTIT_*` variable
        // across the stage-1 `execve`, and no child ever sees the name again.
        // It is absolute: a relative path would be resolved against a working
        // directory stage 1 does not share.
        config.libphp = settings
            .get("BLASTIT_LIBPHP")?
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        // `BLASTIT_PHP_SHIM_DIR` is a development setting (`R8`): production
        // discovery never searches it, so a production boot neither reads nor
        // refuses it, and its stage-1 document carries nothing for it.
        config.php_shim_dir = match mode {
            BootMode::Production => None,
            BootMode::Dev | BootMode::Check => settings
                .get("BLASTIT_PHP_SHIM_DIR")?
                .filter(|value| !value.is_empty())
                .map(PathBuf::from),
        };
        // `ADR-0018` §4: the Node binary is read in this composition root for the
        // reason `BLASTIT_LIBPHP` is, and in every mode: production needs it to
        // start a `node` view (see the comment above).
        config.node = settings
            .get("BLASTIT_NODE")?
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        config.script_name = settings
            .get("BLASTIT_SCRIPT_NAME")?
            .filter(|value| !value.is_empty());
        if let Some(value) = settings.get("BLASTIT_LOG_FORMAT")? {
            config.log_format = match value.as_str() {
                "json" => LogFormat::Json,
                "pretty" => LogFormat::Pretty,
                other => {
                    return Err(invalid(
                        "BLASTIT_LOG_FORMAT",
                        format!("unknown format `{other}`"),
                    ));
                }
            };
        }
        if let Some(value) = settings.get("BLASTIT_LOG_LEVEL")? {
            config.log_level = value
                .parse::<Level>()
                .map_err(|error| invalid("BLASTIT_LOG_LEVEL", error.to_string()))?;
        }
        // `-q`/`-v` (`cli-ux.md` §4.5): applied after the variable, so the flag wins in
        // both directions. Only this in-memory value changes; the environment does not.
        if let Some(level) = overrides.log_level {
            config.log_level = level;
        }
        config.uid_base = defaulted(
            settings.get("BLASTIT_UID_BASE")?,
            "BLASTIT_UID_BASE",
            config.uid_base,
            parse_u32,
        )?;
        config.max_workers = defaulted(
            settings.get("BLASTIT_MAX_WORKERS")?,
            "BLASTIT_MAX_WORKERS",
            config.max_workers,
            parse_u32,
        )?;
        config.view_max_workers = settings
            .get("BLASTIT_VIEW_MAX_WORKERS")?
            .map(|value| parse_u32("BLASTIT_VIEW_MAX_WORKERS", &value))
            .transpose()?;
        config.queue_size = defaulted(
            settings.get("BLASTIT_QUEUE_SIZE")?,
            "BLASTIT_QUEUE_SIZE",
            config.queue_size,
            parse_usize,
        )?;
        config.queue_timeout = defaulted(
            settings.get("BLASTIT_QUEUE_TIMEOUT")?,
            "BLASTIT_QUEUE_TIMEOUT",
            config.queue_timeout,
            parse_duration,
        )?;
        config.request_timeout = defaulted(
            settings.get("BLASTIT_REQUEST_TIMEOUT")?,
            "BLASTIT_REQUEST_TIMEOUT",
            config.request_timeout,
            parse_duration,
        )?;
        config.stuck_threads = defaulted(
            settings.get("BLASTIT_STUCK_THREADS")?,
            "BLASTIT_STUCK_THREADS",
            config.stuck_threads,
            parse_u32,
        )?;
        if let Some(value) = settings.get("BLASTIT_VIEW_SPAWN")? {
            config.view_spawn = match value.as_str() {
                "lazy" => SpawnMode::Lazy,
                "eager" => SpawnMode::Eager,
                other => {
                    return Err(invalid(
                        "BLASTIT_VIEW_SPAWN",
                        format!("unknown mode `{other}` (lazy or eager)"),
                    ));
                }
            };
        }
        config.view_idle_timeout = defaulted(
            settings.get("BLASTIT_VIEW_IDLE_TIMEOUT")?,
            "BLASTIT_VIEW_IDLE_TIMEOUT",
            config.view_idle_timeout,
            parse_duration,
        )?;
        config.view_max_requests = defaulted(
            settings.get("BLASTIT_VIEW_MAX_REQUESTS")?,
            "BLASTIT_VIEW_MAX_REQUESTS",
            config.view_max_requests,
            parse_u64,
        )?;
        config.max_view_processes = settings
            .get("BLASTIT_MAX_VIEW_PROCESSES")?
            .map(|value| parse_u32("BLASTIT_MAX_VIEW_PROCESSES", &value))
            .transpose()?;
        config.view_mem_estimate = defaulted(
            settings.get("BLASTIT_VIEW_MEM_ESTIMATE")?,
            "BLASTIT_VIEW_MEM_ESTIMATE",
            config.view_mem_estimate,
            parse_size,
        )?;
        config.mem_high_watermark_percent = settings
            .get("BLASTIT_MEM_HIGH_WATERMARK")?
            .map(|value| parse_percent("BLASTIT_MEM_HIGH_WATERMARK", &value))
            .transpose()?
            .unwrap_or(config.mem_high_watermark_percent);
        config.immortalize = defaulted(
            settings.get("BLASTIT_IMMORTALIZE")?,
            "BLASTIT_IMMORTALIZE",
            config.immortalize,
            parse_immortalize,
        )?;
        config.max_header_bytes = defaulted(
            settings.get("BLASTIT_MAX_HEADER_BYTES")?,
            "BLASTIT_MAX_HEADER_BYTES",
            config.max_header_bytes,
            parse_size_usize,
        )?;
        config.max_body_bytes = defaulted(
            settings.get("BLASTIT_MAX_BODY_BYTES")?,
            "BLASTIT_MAX_BODY_BYTES",
            config.max_body_bytes,
            parse_size,
        )?;
        config.header_timeout = defaulted(
            settings.get("BLASTIT_HEADER_TIMEOUT")?,
            "BLASTIT_HEADER_TIMEOUT",
            config.header_timeout,
            parse_duration,
        )?;
        config.keepalive_timeout = defaulted(
            settings.get("BLASTIT_KEEPALIVE_TIMEOUT")?,
            "BLASTIT_KEEPALIVE_TIMEOUT",
            config.keepalive_timeout,
            parse_duration,
        )?;
        // D5: fair queuing, and the two knobs of its queue that remain. Every
        // other `BLASTIT_FQ_*` setting is gone: a boot that still sets one is
        // ignored, and the built-in values apply (`Config::fair_config`).
        config.fair_queuing = defaulted(
            settings.get("BLASTIT_FAIR_QUEUING")?,
            "BLASTIT_FAIR_QUEUING",
            config.fair_queuing,
            parse_bool,
        )?;
        config.fq_quantum = defaulted(
            settings.get("BLASTIT_FQ_QUANTUM")?,
            "BLASTIT_FQ_QUANTUM",
            config.fq_quantum,
            parse_duration,
        )?;
        config.fq_max_debt = defaulted(
            settings.get("BLASTIT_FQ_MAX_DEBT")?,
            "BLASTIT_FQ_MAX_DEBT",
            config.fq_max_debt,
            parse_duration,
        )?;
        config.fq_debt_ttl = defaulted(
            settings.get("BLASTIT_FQ_DEBT_TTL")?,
            "BLASTIT_FQ_DEBT_TTL",
            config.fq_debt_ttl,
            parse_duration,
        )?;
        let (client_ip_header, trusted_proxies) = client_ip_settings(
            settings.get("BLASTIT_CLIENT_IP_HEADER")?,
            settings.get("BLASTIT_TRUSTED_PROXIES")?,
            &config.client_ip_header,
            &config.trusted_proxies,
        )?;
        config.client_ip_header = client_ip_header;
        config.trusted_proxies = trusted_proxies;
        config.warnings = preset_warnings;
        if let Some(value) = settings
            .get("BLASTIT_HEALTH_PATH")?
            .filter(|value| !value.is_empty())
        {
            config.health_path = value;
        }
        // Per-proxy caps are named after the manifest's proxies, so a preset
        // cannot supply them; this scans the environment as it always did.
        config.proxy_max_connections = proxy_max_connections()?;
        config.env_strip = settings
            .get("BLASTIT_ENV_STRIP")?
            .filter(|value| !value.is_empty());
        config.seccomp = defaulted(
            settings.get("BLASTIT_SECCOMP")?,
            "BLASTIT_SECCOMP",
            config.seccomp,
            parse_bool,
        )?;
        // R18: a preset deployment may not run without the filters. Outside a
        // preset the emergency value is honoured, loudly.
        if !config.seccomp {
            if let Some(preset) = chosen {
                return Err(invalid(
                    "BLASTIT_SECCOMP",
                    format!(
                        "must not be 0 while preset `{}` is active: remove \
                         BLASTIT_SECCOMP or set BLASTIT_SECCOMP=1",
                        preset.name()
                    ),
                ));
            }
            config.warnings.push(Warning::SeccompDisabled);
        }
        config.graceful_timeout = defaulted(
            settings.get("BLASTIT_GRACEFUL_TIMEOUT")?,
            "BLASTIT_GRACEFUL_TIMEOUT",
            config.graceful_timeout,
            parse_duration,
        )?;
        config.warmup = settings
            .get("BLASTIT_WARMUP")?
            .filter(|value| !value.is_empty());
        config.frame_max = defaulted(
            settings.get("BLASTIT_FRAME_MAX")?,
            "BLASTIT_FRAME_MAX",
            config.frame_max,
            parse_size_usize,
        )?;
        config.backlog = defaulted(
            settings.get("BLASTIT_BACKLOG")?,
            "BLASTIT_BACKLOG",
            config.backlog,
            parse_i32,
        )?;
        config.max_connections = defaulted(
            settings.get("BLASTIT_MAX_CONNECTIONS")?,
            "BLASTIT_MAX_CONNECTIONS",
            config.max_connections,
            parse_usize,
        )?;
        config.validate()?;
        config.preset = chosen.map(PresetChoice::resolve);
        Ok(config)
    }
}

/// The map key of a proxy name: lower-cased, with `-` folded to `_`, because
/// §8.2 spells the variable `BLASTIT_PROXY_<NAME>_MAX_CONNECTIONS`.
pub(super) fn proxy_key(name: &str) -> String {
    name.to_ascii_lowercase().replace('-', "_")
}

/// Reads every `BLASTIT_PROXY_<NAME>_MAX_CONNECTIONS` in the environment.
fn proxy_max_connections() -> Result<BTreeMap<String, u32>, ConfigError> {
    const PREFIX: &str = "BLASTIT_PROXY_";
    const SUFFIX: &str = "_MAX_CONNECTIONS";
    let mut map = BTreeMap::new();
    for (variable, value) in std::env::vars() {
        let Some(rest) = variable.strip_prefix(PREFIX) else {
            continue;
        };
        let Some(name) = rest.strip_suffix(SUFFIX) else {
            continue;
        };
        if name.is_empty() {
            return Err(invalid(&variable, "the proxy name is empty".to_string()));
        }
        let value = parse_u32(&variable, &value)?;
        map.insert(proxy_key(name), value);
    }
    Ok(map)
}

/// `BLASTIT_TRUST_FORWARDED` was replaced by `BLASTIT_TRUSTED_PROXIES` (D5).
///
/// Set at all, in every boot mode, it refuses the boot before anything else is
/// read. The value is not named: a refusal says what to use instead, and never
/// echoes what the operator wrote.
fn refuse_retired_trust_forwarded() -> Result<(), ConfigError> {
    if std::env::var_os("BLASTIT_TRUST_FORWARDED").is_some() {
        return Err(invalid(
            "BLASTIT_TRUST_FORWARDED",
            "retired; use BLASTIT_TRUSTED_PROXIES instead (1 meant *, which trusts every \
             peer; 0 meant an empty list)"
                .to_string(),
        ));
    }
    Ok(())
}

/// Reads one environment variable, or `None` when it is unset.
pub(super) fn variable(name: &str) -> Result<Option<String>, ConfigError> {
    match std::env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => Err(ConfigError::NotUnicode {
            variable: name.to_string(),
        }),
    }
}

/// Applies `parse` to a variable only when it is set.
fn defaulted<T, F>(
    value: Option<String>,
    name: &str,
    default: T,
    parse: F,
) -> Result<T, ConfigError>
where
    F: FnOnce(&str, &str) -> Result<T, ConfigError>,
{
    match value {
        Some(value) => parse(name, &value),
        None => Ok(default),
    }
}
