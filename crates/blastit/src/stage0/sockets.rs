use std::os::fd::AsRawFd;
use std::os::unix::net::UnixListener;

use blastit_dbproxy::ListenerSpec;
use blastit_manifest::{Manifest, PgGrant, ProxyName, UidLayout};
use blastit_sys::{bind_unix_listener, make_private_dir};

use crate::config::view_dir;
use crate::logs::{Emitter, fail};

use super::gates::ServeGates;

/// Creates every view's private directory and binds the pg sockets it may use
/// (§2.2).
///
/// One listener per (route, `postgresql` proxy) the route names: its effective
/// grants, and the empty grants it declares explicitly (see
/// [`route_declares_proxy`]). The socket's port comes from `blastit_env`'s
/// per-proxy assignment, so every process derives the same number from the same
/// manifest (§5.2).
///
/// `_serve_gates` is the point of the signature: it can only be
/// built by [`ServeGates::clear`], which runs [`super::gates::raw_ingress_gate`], so no caller
/// can reach a bound view socket without the `ADR-0011` gate having run first.
/// The ordering is checked by the compiler — an unprivileged test cannot stand
/// where stage 0's refusal lives.
pub(super) fn bind_view_sockets(
    emitter: &Emitter,
    manifest: &Manifest,
    prepared: &blastit_env::Prepared,
    layout: &UidLayout,
    _serve_gates: &ServeGates,
) -> Vec<(UnixListener, ListenerSpec)> {
    let mut listeners = Vec::new();
    for (index, route) in manifest.routes().iter().enumerate() {
        let uid = layout.view(index);
        let dir = view_dir(uid);
        // Every route gets a directory: a view `chdir`s into it and uses it as
        // `HOME` and `TMPDIR` (§5.3, §7.2).
        if let Err(err) = make_private_dir(&dir, uid, 0o700) {
            fail(emitter, &format!("{}: {err}", dir.display()));
        }
        // Effective grants first (the order the manifest's proxies sort in),
        // then the declared-but-empty ones, so a manifest that granted
        // something keeps exactly the sockets it had before.
        let effective = manifest.effective_grants(index);
        let mut wanted: Vec<(usize, &ProxyName, Option<&PgGrant>)> = Vec::new();
        for (proxy_name, grant) in &effective {
            let Some(pg) = grant.as_postgresql() else {
                continue;
            };
            let Some(proxy_index) = prepared
                .upstreams()
                .iter()
                .position(|(name, _)| name.as_str() == proxy_name.as_str())
            else {
                continue;
            };
            wanted.push((proxy_index, proxy_name, Some(pg)));
        }
        for (proxy_index, (proxy_name, _upstream)) in prepared.upstreams().iter().enumerate() {
            if effective.contains_key(proxy_name)
                || !route_declares_proxy(manifest, index, proxy_name)
            {
                continue;
            }
            wanted.push((proxy_index, proxy_name, None));
        }
        for (proxy_index, proxy_name, grant) in wanted {
            let Some(port) = blastit_env::postgresql::local_port(proxy_index) else {
                fail(
                    emitter,
                    &format!(
                        "{}: no local port left for the postgresql proxies",
                        proxy_name.as_str()
                    ),
                );
            };
            let path = dir.join(crate::sockpath::socket_name(port));
            let listener = match bind_unix_listener(&path, uid, 0o600) {
                Ok(listener) => listener,
                Err(err) => fail(emitter, &format!("{}: {err}", path.display())),
            };
            let (queries, transaction_control, unrestricted, tables) = match grant {
                Some(pg) => (
                    pg.queries().to_vec(),
                    pg.transaction_control(),
                    pg.is_unrestricted(),
                    pg.tables().clone(),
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
    // The descriptor number of each listener is only known once the list is
    // built, and it is the number the child sees after the fork.
    for (listener, spec) in &mut listeners {
        spec.fd = listener.as_raw_fd();
    }
    listeners
}

/// Whether the route at `index` names `proxy` at all, even with an empty grant.
///
/// `Manifest::effective_grants` drops an empty grant, because it grants nothing;
/// the documentation still promises the route a listener that denies every
/// statement (`docs/local.md`: "`queries = []` gives it a listener that denies
/// every statement"), so the *declaration* is what decides the socket. A route
/// with no `[route.<proxy>]` and no group that names the proxy still gets no
/// listener, which is the other half of that page.
pub(crate) fn route_declares_proxy(manifest: &Manifest, index: usize, proxy: &ProxyName) -> bool {
    let Some(route) = manifest.routes().get(index) else {
        return false;
    };
    if route.grants().contains_key(proxy) {
        return true;
    }
    manifest
        .global_groups()
        .iter()
        .chain(route.groups().iter())
        .filter_map(|name| manifest.groups().get(name))
        .any(|group| group.grants().contains_key(proxy))
}
