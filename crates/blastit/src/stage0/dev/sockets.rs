use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::net::UnixListener;

use blastit_dbproxy::ListenerSpec;
use blastit_manifest::Manifest;
use blastit_sys::bind_unix_listener;

use crate::dev_learn::DevRoot;
use crate::logs::Emitter;
use crate::stage0::sockets::route_declares_proxy;

use super::abort::fail_with_root;

/// The dev-only dbproxy policy channel (`ADR-0014` §4).
///
/// One `AF_UNIX`/`SOCK_STREAM` socketpair, created here and nowhere else: stage
/// 1's end travels across the `execve` as `--dev-policy-fd`, dbproxy's end
/// travels in its configuration document as `policy_fd` (legal only with
/// `dev_policy`). Both ends are close-on-exec at birth and switch to
/// non-blocking, because the supervisor writes its document through its poll set
/// and treats a short write as "wait for writability", never as a blocking call.
///
/// `--no-reload`, production, `check` and `test` never call this: the channel is
/// as dev-only as the watcher it exists to serve.
pub(super) fn dev_policy_channel(emitter: &Emitter, root: &DevRoot) -> (OwnedFd, OwnedFd) {
    let (stage1, dbproxy) = match blastit_sys::socketpair_stream() {
        Ok(pair) => pair,
        Err(err) => fail_with_root(emitter, root, &format!("dev policy socket: {err}")),
    };
    for end in [&stage1, &dbproxy] {
        if let Err(err) = rustix::fs::fcntl_setfl(end, rustix::fs::OFlags::NONBLOCK) {
            fail_with_root(emitter, root, &format!("dev policy socket: {err}"));
        }
    }
    (stage1, dbproxy)
}

/// Binds the per-route sockets of a `dev` boot (`R20`).
///
/// In production the (route, proxy) pairs are the route's effective grants; in
/// `dev --learn` every declared `postgresql` proxy is bound for every route, so
/// one pass sees the statements a route would need grants for.
pub(super) fn dev_view_sockets(
    root: &DevRoot,
    manifest: &Manifest,
    prepared: &blastit_env::Prepared,
    learn: bool,
) -> Result<Vec<(UnixListener, ListenerSpec)>, String> {
    let uid = crate::dev_learn::euid();
    let mut listeners: Vec<(UnixListener, ListenerSpec)> = Vec::new();
    if learn {
        for (proxy_index, (proxy_name, _upstream)) in prepared.upstreams().iter().enumerate() {
            let Some(port) = blastit_env::postgresql::local_port(proxy_index) else {
                return Err(format!(
                    "{}: no local port left for the postgresql proxies",
                    proxy_name.as_str()
                ));
            };
            let path = root.view_dir(0).join(crate::sockpath::socket_name(port));
            let listener = bind_unix_listener(&path, uid, 0o600)
                .map_err(|err| format!("{}: {err}", path.display()))?;
            listeners.push((
                listener,
                ListenerSpec::enforcing(
                    crate::dev_learn::LEARN_FALLBACK_ROUTE,
                    proxy_name.as_str(),
                    uid,
                    Vec::new(),
                    false,
                    false,
                    Default::default(),
                ),
            ));
        }
    }
    let slot_offset = usize::from(learn);
    for (index, route) in manifest.routes().iter().enumerate() {
        let slot = index + slot_offset;
        for (proxy_index, (proxy_name, _upstream)) in prepared.upstreams().iter().enumerate() {
            let grant = manifest
                .effective_grants(index)
                .get(proxy_name)
                .and_then(|grant| grant.as_postgresql())
                .cloned();
            // A route with no declaration at all gets no socket. A route that
            // declares the proxy with an empty grant still gets one, so its
            // statements are denied with `42501` instead of the connection
            // failing with `ENOENT` (`docs/local.md`).
            if grant.is_none() && !learn && !route_declares_proxy(manifest, index, proxy_name) {
                continue;
            }
            let Some(port) = blastit_env::postgresql::local_port(proxy_index) else {
                return Err(format!(
                    "{}: no local port left for the postgresql proxies",
                    proxy_name.as_str()
                ));
            };
            let path = root.view_dir(slot).join(crate::sockpath::socket_name(port));
            // `SO_PASSCRED` and `0600`, owned by the one uid that may connect:
            // in `dev` that is the caller, the only identity a view has.
            let listener = bind_unix_listener(&path, uid, 0o600)
                .map_err(|err| format!("{}: {err}", path.display()))?;
            let (queries, transaction_control, unrestricted, tables) = match &grant {
                Some(grant) => (
                    grant.queries().to_vec(),
                    grant.transaction_control(),
                    grant.is_unrestricted(),
                    grant.tables().clone(),
                ),
                None => (Vec::new(), false, false, Default::default()),
            };
            listeners.push((
                listener,
                ListenerSpec::enforcing(
                    route.name(),
                    proxy_name.as_str(),
                    uid,
                    queries,
                    transaction_control,
                    unrestricted,
                    tables,
                ),
            ));
        }
    }
    for (listener, spec) in &mut listeners {
        spec.fd = listener.as_raw_fd();
    }
    Ok(listeners)
}
