//! The re-exec of a reload cycle (§4.6 step 6): the `execve` that replaces this image
//! with a fresh stage 1, and the adoption document that hands it the children.

use std::ffi::CString;
use std::os::fd::{AsRawFd, BorrowedFd};

use blastit_sys::pipe;

use super::cycle::Cycle;
use super::{Adoption, ComponentFds, Supervisor};

impl<'a> Supervisor<'a> {
    /// Replaces this image with a fresh stage 1 that adopts `:8080` (§4.6 step 6).
    ///
    /// An `execve` that returns is fatal: there is no event loop left to rebuild,
    /// and a half-started reload must never keep serving.
    pub(super) fn exec_cycle(&mut self, cycle: Cycle) -> ! {
        // No probe child may outlive this image: the replacement would not know it, and the
        // child's answer would describe a save the replacement has already read (#643).
        self.end_live_probe();
        let Cycle { handoff, since, .. } = cycle;
        // A copy, so no borrow of `self` lives across the `fail` calls below.
        let Some(source) = self.reload_source.clone() else {
            self.fail("reload: there is no stage-1 program to re-exec");
        };
        let Some(adoption) = self.adoption.take() else {
            self.fail("reload: this boot forked no components to adopt");
        };
        let document = match adoption_document(&adoption) {
            Ok(document) => document,
            Err(message) => self.fail(&message),
        };
        // The configuration bytes this image was started with, on a fresh pipe.
        let (config_read, config_write) = match pipe() {
            Ok(pair) => pair,
            Err(err) => self.fail(&format!("reload: the configuration pipe: {err}")),
        };
        let (adopt_read, adopt_write) = match pipe() {
            Ok(pair) => pair,
            Err(err) => self.fail(&format!("reload: the adoption pipe: {err}")),
        };
        {
            use std::io::Write as _;
            for (fd, bytes) in [
                (config_write, source.config.as_slice()),
                (adopt_write, document.as_slice()),
            ] {
                let mut file = std::fs::File::from(fd);
                if let Err(err) = file.write_all(bytes) {
                    self.fail(&format!("reload: writing the reload pipes: {err}"));
                }
            }
        }

        let mut argv: Vec<CString> = source.program.clone();
        for token in [
            "--stage=1".to_string(),
            format!("--config-fd={}", config_read.as_raw_fd()),
            format!("--dev-root={}", source.dev_root.display()),
            format!("--dev-host={}", source.dev_host),
            "--dev-reload=on".to_string(),
            format!("--dev-reload-since={since}"),
            format!("--dev-adopt-fd={}", adopt_read.as_raw_fd()),
            format!("--dev-manifest-fd={}", handoff.as_raw_fd()),
        ] {
            match CString::new(token) {
                Ok(token) => argv.push(token),
                Err(_) => self.fail("reload: a reload argument contains a NUL byte"),
            }
        }
        let mut keep = vec![
            config_read.as_raw_fd(),
            adopt_read.as_raw_fd(),
            handoff.as_raw_fd(),
            adoption.http.stdout,
            adoption.http.stderr,
            adoption.http.events,
        ];
        if let Some(dbproxy) = &adoption.dbproxy {
            keep.extend([dbproxy.stdout, dbproxy.stderr, dbproxy.events]);
        }
        if let Some(chan) = &adoption.chan {
            keep.push(chan.as_raw_fd());
        }
        if let Some((obs, ctl)) = adoption.learn {
            keep.push(obs);
            if let Some(ctl) = ctl {
                keep.push(ctl);
            }
        }
        if let Some(policy) = &adoption.policy {
            keep.push(policy.as_raw_fd());
        }
        if let Some((lib, shim)) = &adoption.py_fds {
            keep.push(lib.as_raw_fd());
            keep.push(shim.as_raw_fd());
        }
        for fd in keep {
            // SAFETY: every number came from a descriptor this process owns.
            let borrowed = unsafe { BorrowedFd::borrow_raw(fd) };
            if let Err(err) = blastit_sys::set_cloexec(borrowed, false) {
                self.fail(&format!("reload: clearing FD_CLOEXEC: {err}"));
            }
        }
        let env: Vec<(String, String)> = std::env::vars_os()
            .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
            .collect();
        let Some(program) = argv.first().cloned() else {
            self.fail("reload: the stage-1 program prefix is empty");
        };
        if let Err(err) = blastit_sys::restore_signal_mask_in_child(self.mask) {
            self.fail(&format!("reload: restoring the signal mask: {err}"));
        }
        crate::coverage::flush();
        let err = blastit_sys::exec(&program, &argv, &env);
        // A reload that never started must not keep serving.
        self.kill_all();
        crate::logs::write_line(libc::STDERR_FILENO, &format!("reload: exec stage 1: {err}"));
        crate::coverage::flush();
        // SAFETY: init is exiting; `_exit` runs no handler and cannot deadlock.
        unsafe { libc::_exit(1) }
    }
}

/// The adoption document of §4.6 step 7, UTF-8 JSON and bounded.
///
/// Unknown or missing key in the new image refuses the boot; every descriptor
/// named here was cleared of `FD_CLOEXEC` by [`Supervisor::exec_cycle`]. It is
/// written as one line so a bound of 4096 bytes is a fact about the document
/// a test can check, not a hope.
fn adoption_document(adoption: &Adoption) -> Result<Vec<u8>, String> {
    let component = |fds: &ComponentFds| {
        serde_json::json!({
            "pid": fds.pid,
            "stdout": fds.stdout,
            "stderr": fds.stderr,
            "events": fds.events,
        })
    };
    // Released only by a shutdown, which never re-execs (`begin_shutdown` drops the
    // cycle): a cycle that reaches here without its channel has nothing to hand over.
    let Some(chan) = &adoption.chan else {
        return Err("reload: the scheduler's channel was already released".to_string());
    };
    let mut document = serde_json::json!({
        "version": 1,
        "http": component(&adoption.http),
        "chan": chan.as_raw_fd(),
    });
    if let Some(dbproxy) = &adoption.dbproxy {
        document["dbproxy"] = component(dbproxy);
    }
    if let Some((obs, ctl)) = adoption.learn {
        document["learn"] = match ctl {
            Some(ctl) => serde_json::json!({ "obs": obs, "ctl": ctl }),
            None => serde_json::json!({ "obs": obs }),
        };
    }
    if let Some(policy) = &adoption.policy {
        document["policy"] = serde_json::json!(policy.as_raw_fd());
    }
    // §1.2.1 item 6: the Python handoff crosses the same barrier, so the next
    // image re-verifies the objects instead of re-opening them by path.
    if let Some((lib, shim)) = &adoption.py_fds {
        document["py_lib"] = serde_json::json!(lib.as_raw_fd());
        document["py_shim"] = serde_json::json!(shim.as_raw_fd());
    }
    serde_json::to_vec(&document).map_err(|err| format!("reload: the adoption document: {err}"))
}
