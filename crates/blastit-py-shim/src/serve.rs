#![allow(unsafe_code)]

//! `serve_view`: the child entry that runs one view (design §1.2, §4).
//!
//! By the time this is called the caller has already run
//! [`blastit_sys::child::enter`]: descriptors, limits, umask, working directory,
//! privileges, the seccomp filter and the mask are in place, and the process is
//! the view's own uid. What is left is what only an interpreter can do — point
//! `os.environ` at the private scratch directory, own the inherited
//! descriptors, and hand the GIL to [`serve_reporting`].

use std::ffi::OsStr;
use std::os::fd::FromRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::{UnixDatagram, UnixStream};
use std::path::Path;

use blastit_view::LoadedReport;
use blastit_view_python::{WsgiConfig, serve_reporting, set_view_environment};
use pyo3::prelude::*;

use crate::boot::Zygote;
use crate::request::Serve;

/// Serves the view until the scheduler's end closes `view.chan`.
///
/// # Errors
///
/// A sentence naming the view and the transport failure: a channel that could
/// not be read, bytes that are not a frame stream, or a configuration this
/// process cannot serve. Whatever the application does is its own request's
/// problem and never reaches here.
pub(crate) fn serve_view(zygote: &Zygote, req: &Serve) -> Result<(), String> {
    if req.view_fd < 0 {
        return Err("serve_view: no view descriptor was handed to the child".to_string());
    }
    Python::attach(|py| {
        if let Some(home) = &req.home {
            set_view_environment(py, Path::new(OsStr::from_bytes(home)))
                .map_err(|err| format!("the view's private HOME/TMPDIR could not be set: {err}"))?;
        }
        // SAFETY: the descriptors were created by the parent, survive the fork,
        // and are this process's from here on — the streams close them.
        let chan = unsafe { UnixStream::from_raw_fd(req.view_fd) };
        let loaded = (req.loaded_fd >= 0).then(|| LoadedReport {
            // SAFETY: as above, and the report socket is per spawn.
            socket: unsafe { UnixDatagram::from_raw_fd(req.loaded_fd) },
            source: req.loaded_source,
        });
        let config = WsgiConfig {
            route_name: req.route.clone(),
            script_name: req.script_name.clone(),
            frame_limits: req
                .max_frame
                .and_then(|max_frame| blastit_frame::Limits::new(max_frame).ok())
                .unwrap_or_default(),
            max_threads: req.max_threads,
        };
        serve_reporting(py, chan, zygote.app.clone_ref(py), config, loaded)
            .map_err(|err| format!("view {}: {err}", req.route))
    })
}
