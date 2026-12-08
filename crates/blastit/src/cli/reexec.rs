//! The internal grammar: the arguments blastit writes for its own images (`cli-ux.md` §4.4).
//!
//! A process tree starts itself with `--stage=1 --config-fd=N …` and
//! `--role=dbproxy …`, and `blastit dev` passes its `--dev-*` tokens the same way.
//! Those spellings are parsed here and nowhere else: this type has no help, no
//! suggestion and no completion, and [`super::args::Cli`] has no field for any of
//! them. Clap suggests hidden arguments too, so hiding them was not enough.
//!
//! [`super::route`] selects this grammar when an argument's key is `--stage` or
//! `--role`, as the process tree always spells them. Its refusals exit `1`.

use std::net::IpAddr;
use std::os::fd::RawFd;
use std::path::PathBuf;

use clap::Parser;

/// The internal arguments of one stage-0, stage-1 or role image.
#[derive(Debug, Parser)]
#[command(
    name = "blastit",
    disable_help_flag = true,
    disable_help_subcommand = true,
    disable_version_flag = true
)]
pub struct Reexec {
    /// `--stage=N`: `0` (stage 0, the default) or `1` (the serving stage).
    #[arg(long, value_name = "N")]
    pub stage: Option<u32>,
    /// `--role=NAME`: one of the roles this image plays on its own.
    #[arg(long, value_name = "ROLE")]
    pub role: Option<String>,
    /// `--config-fd=N`: the configuration document stage 1 reads.
    #[arg(long, value_name = "FD", value_parser = descriptor)]
    pub config_fd: Option<RawFd>,
    /// `--dbproxy-pid=N`: the database proxy's process, for stage 1 to supervise.
    #[arg(long, value_name = "PID")]
    pub dbproxy_pid: Option<i32>,
    /// `--dbproxy-events-fd=N`.
    #[arg(long, value_name = "FD", value_parser = descriptor)]
    pub dbproxy_events_fd: Option<RawFd>,
    /// `--dbproxy-stdout-fd=N`.
    #[arg(long, value_name = "FD", value_parser = descriptor)]
    pub dbproxy_stdout_fd: Option<RawFd>,
    /// `--dbproxy-stderr-fd=N`.
    #[arg(long, value_name = "FD", value_parser = descriptor)]
    pub dbproxy_stderr_fd: Option<RawFd>,
    /// `--secrets-fd=N`: the database proxy's secrets pipe.
    #[arg(long, value_name = "FD", value_parser = descriptor)]
    pub secrets_fd: Option<RawFd>,
    /// `--events-fd=N`: the event stream of the role.
    #[arg(long, value_name = "FD", value_parser = descriptor)]
    pub events_fd: Option<RawFd>,
    /// `--ready-fd=N`: where the role reports that it serves.
    #[arg(long, value_name = "FD", value_parser = descriptor)]
    pub ready_fd: Option<RawFd>,
    /// `--seccomp=0|1`: the filters of the database proxy role.
    #[arg(long, value_name = "0|1", value_parser = zero_or_one)]
    pub seccomp: Option<bool>,
    /// `--preset=NAME`: refused here, because only stage 0 reads presets.
    #[arg(long, value_name = "NAME")]
    pub preset: Option<String>,
    /// `--dev-root=DIR`: the ephemeral root `blastit dev` created.
    #[arg(long, value_name = "DIR")]
    pub dev_root: Option<PathBuf>,
    /// `--dev-host=ADDR`: the address stage 1 binds for `blastit dev`.
    #[arg(long, value_name = "ADDR", value_parser = super::args::host_value)]
    pub dev_host: Option<IpAddr>,
    /// `--dev-obs-fd=N`: stage 1's end of the `--learn` observation pipe.
    #[arg(long, value_name = "FD", value_parser = descriptor)]
    pub dev_obs_fd: Option<RawFd>,
    /// `--dev-ctl-fd=N`: the `--learn` attribution socket's stage-1 end.
    #[arg(long, value_name = "FD", value_parser = descriptor)]
    pub dev_ctl_fd: Option<RawFd>,
    /// `--dev-reload=on|off`: whether stage 1 builds the live-reload watcher.
    #[arg(long, value_name = "on|off", value_parser = on_off)]
    pub dev_reload: Option<bool>,
    /// `--dev-adopt-fd=N`: the adoption document of a reload cycle.
    #[arg(long, value_name = "FD", value_parser = descriptor)]
    pub dev_adopt_fd: Option<RawFd>,
    /// `--dev-manifest-fd=N`: the Blastfile text a reload cycle hands over.
    #[arg(long, value_name = "FD", value_parser = descriptor)]
    pub dev_manifest_fd: Option<RawFd>,
    /// `--dev-policy-fd=N`: this image's end of the dev-only dbproxy policy socket.
    #[arg(long, value_name = "FD", value_parser = descriptor)]
    pub dev_policy_fd: Option<RawFd>,
    /// `--dev-reload-since=NANOS`: when the reload cycle began.
    #[arg(long, value_name = "NANOS", value_parser = nanos)]
    pub dev_reload_since: Option<u128>,
    /// `--py-lib-fd=N`: the pinned `libpython` stage 0 opened.
    #[cfg(feature = "python")]
    #[arg(long, value_name = "FD", value_parser = descriptor)]
    pub py_lib_fd: Option<RawFd>,
    /// `--py-shim-fd=N`: the pinned per-minor shim, beside `--py-lib-fd`.
    #[cfg(feature = "python")]
    #[arg(long, value_name = "FD", value_parser = descriptor)]
    pub py_shim_fd: Option<RawFd>,
}

impl Reexec {
    /// The rules that span arguments, in the order the grammar always checked them.
    ///
    /// # Errors
    ///
    /// A sentence naming the rule that the line breaks.
    pub fn validate(&self) -> Result<(), String> {
        if self.preset.is_some() {
            return Err("`--preset` is only for stage 0".to_string());
        }
        // `--seccomp` is how the filters reach the one role that is `execve`'d
        // with an empty environment; every other role inherits the variable.
        if self.seccomp.is_some() && self.role.as_deref() != Some("dbproxy") {
            return Err("`--seccomp` is only for `--role=dbproxy`".to_string());
        }
        if self.any_dev() && (self.stage != Some(1) || self.role.is_some()) {
            return Err("`--dev-*` arguments are only for `--stage=1`".to_string());
        }
        if self.any_dev() && self.dev_root.is_none() {
            return Err("`--dev-*` arguments need `--dev-root`".to_string());
        }
        // The handed Blastfile belongs to the replacement it is adopted with.
        if self.dev_manifest_fd.is_some() != self.dev_adopt_fd.is_some() {
            return Err("`--dev-manifest-fd` and `--dev-adopt-fd` come together".to_string());
        }
        #[cfg(feature = "python")]
        {
            let stage_one = self.stage == Some(1) || self.role.as_deref() == Some("load-probe");
            if (self.py_lib_fd.is_some() || self.py_shim_fd.is_some()) && !stage_one {
                return Err(
                    "`--py-lib-fd`/`--py-shim-fd` are only for `--stage=1` and `--role=load-probe`"
                        .to_string(),
                );
            }
            if self.py_lib_fd.is_some() != self.py_shim_fd.is_some() {
                return Err("`--py-lib-fd` and `--py-shim-fd` must be given together".to_string());
            }
        }
        Ok(())
    }

    /// Whether any `--dev-*` argument is present.
    fn any_dev(&self) -> bool {
        self.dev_root.is_some()
            || self.dev_host.is_some()
            || self.dev_obs_fd.is_some()
            || self.dev_ctl_fd.is_some()
            || self.dev_reload.is_some()
            || self.dev_adopt_fd.is_some()
            || self.dev_manifest_fd.is_some()
            || self.dev_policy_fd.is_some()
            || self.dev_reload_since.is_some()
    }
}

/// A descriptor number: zero or more, as the kernel numbers them.
fn descriptor(value: &str) -> Result<RawFd, String> {
    match value.parse::<RawFd>() {
        Ok(fd) if fd >= 0 => Ok(fd),
        _ => Err(format!("expected a descriptor number, not `{value}`")),
    }
}

/// A `0`/`1` argument, the spelling every boolean of this grammar uses.
fn zero_or_one(value: &str) -> Result<bool, String> {
    match value {
        "1" => Ok(true),
        "0" => Ok(false),
        other => Err(format!("expected 0 or 1, not `{other}`")),
    }
}

/// An `on`/`off` argument, the spelling of the reload token.
fn on_off(value: &str) -> Result<bool, String> {
    match value {
        "on" => Ok(true),
        "off" => Ok(false),
        other => Err(format!("expected on or off, not `{other}`")),
    }
}

/// A unix-nanosecond instant.
fn nanos(value: &str) -> Result<u128, String> {
    value
        .parse()
        .map_err(|_| format!("expected a unix-nanosecond number, not `{value}`"))
}
