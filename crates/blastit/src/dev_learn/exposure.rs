//! `blastit dev`'s `--host` exposure guard (`R19`, `R22`): who runs the
//! process, which addresses are loopback, and the acknowledgement an exposed
//! bind needs.

use super::EXPOSE_VARIABLE;

/// The effective uid every `dev` process runs as (`R19`).
pub fn euid() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// Whether `host` is one the loopback binds.
pub fn is_loopback(host: &std::net::IpAddr) -> bool {
    host.is_loopback()
}

/// The sentence a non-loopback `--host` without the acknowledgement fails with.
///
/// It names the variable to set and the fact that matters: the simulation has no
/// authentication (`S3`).
pub fn exposure_error(host: &std::net::IpAddr) -> String {
    format!(
        "`--host {host}` exposes `blastit dev` beyond loopback. The simulation has no \
         authentication: anyone who reaches it drives every route as uid {}. Set \
         {EXPOSE_VARIABLE}=1 if that is what you want",
        euid()
    )
}

/// Whether the operator acknowledged the exposure (`R22`).
pub fn expose_requested() -> bool {
    std::env::var_os(EXPOSE_VARIABLE).is_some_and(|value| value == "1")
}
