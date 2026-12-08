//! The routing table a boot serves and the listener it binds (§4.6 step 7, `R22`).
//!
//! Moved out of `boot.rs` to keep that file under its line limit: the bodies are the ones
//! `run` had, and their refusals are the same sentences.

use std::net::{SocketAddr, TcpListener};

use blastit_manifest::{Manifest, RoutingTable};
use blastit_sys::bind_tcp;

use crate::config::Config;
use crate::dev_learn::Dev;
use crate::logs::Emitter;
use crate::stage1::serve::learn_routing_table;
use crate::stage1::{fail, fail_refused};

/// The routing table this boot serves. `dev --learn` reserves slot `0` for the scheduler's
/// unrouted-request fallback (`R26`, `R27`), so it builds the learn table instead.
pub(super) fn routing_table(
    emitter: &Emitter,
    dev: Option<&Dev>,
    learn: bool,
    manifest: &Manifest,
) -> RoutingTable {
    if dev.is_some() && learn {
        match learn_routing_table(manifest) {
            Ok(table) => table,
            Err(errors) => fail(emitter, dev, &errors),
        }
    } else {
        match RoutingTable::new(manifest) {
            Ok(table) => table,
            Err(errors) => fail(emitter, dev, &errors.to_string()),
        }
    }
}

/// The listener this boot binds, or `None` for a replacement image.
///
/// `blastit dev` binds the address the operator asked for; production binds every interface
/// and is protected by the deployment around it (`R22`). A reload's replacement image binds
/// nothing: `http` already owns `:8080` and adopted connections keep their byte stream
/// (§4.6 step 7), which is what `adopted` says.
pub(super) fn bind_listener(
    emitter: &Emitter,
    dev: Option<&Dev>,
    config: &Config,
    adopted: bool,
) -> Option<TcpListener> {
    if adopted {
        return None;
    }
    let bind = match dev {
        Some(dev) => SocketAddr::from((dev.host(), config.port)),
        None => SocketAddr::from(([0, 0, 0, 0], config.port)),
    };
    match bind_tcp(bind, config.backlog) {
        Ok(listener) => Some(listener),
        Err(err) => fail_refused(
            emitter,
            dev,
            &format!("binding {bind}: {err}"),
            err.raw_os_error(),
        ),
    }
}
