use std::collections::BTreeMap;
use std::io::Write;
use std::os::fd::{AsRawFd, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixListener;

use blastit_dbproxy::{DbproxyConfig, ListenerSpec, ProxySpec, write_config};
use blastit_events::Stream;
use blastit_sys::{
    Fork, Signal, current_signal_mask, exec, harden_child, pipe, restore_signal_mask_in_child,
    set_cloexec, set_dumpable,
};

use crate::child::ChildIo;
use crate::logs::{Emitter, fail};
use crate::stage0::MAX_CONFIG_DOCUMENT;
use crate::stage0::dbproxy::{
    DbproxyHandover, dbproxy_limits, emit_child_output, wait_ready_with_line,
};
use crate::stage0::document::{RESTART_MEMBER, config_document};
use crate::stage0::exec::{cstring, program, reexec_argv, stage1_env};

use super::DevBoot;
use super::abort::{cstring_dev, fail_dev_root, fail_with_root, pipe_dev, reexec_argv_dev};

/// Forks dbproxy for a `dev` boot (`R19`, `R21`).
///
/// The child is not `setresuid`'d: it already runs as the caller. Everything
/// else is the production sequence — empty `environ`, `PDEATHSIG`, no
/// `no_new_privs` exceptions, the role's seccomp filter — and the configuration
/// carries the `--learn` descriptors when the boot asked for them.
pub(super) fn fork_dbproxy_dev(
    emitter: &Emitter,
    boot: &DevBoot<'_>,
    prepared: &blastit_env::Prepared,
    listeners: Vec<(UnixListener, ListenerSpec)>,
    obs_fd: Option<std::os::fd::RawFd>,
    policy_fd: Option<std::os::fd::RawFd>,
) -> Option<DbproxyHandover> {
    if listeners.is_empty() {
        return None;
    }
    let uid = crate::dev_learn::euid();
    let proxies: Vec<ProxySpec> =
        crate::dbproxy_wiring::proxy_specs(prepared, |name| boot.config.max_connections_for(name));
    let mut document = DbproxyConfig::enforcing(
        proxies,
        listeners.iter().map(|(_, spec)| spec.clone()).collect(),
    );
    document.mode = if obs_fd.is_some() {
        blastit_dbproxy::ListenerMode::Learn
    } else {
        blastit_dbproxy::ListenerMode::Enforce
    };
    // In `dev` the listener's uid is the caller's; root is only ever the caller
    // when the whole suite runs as root, and then it *is* the view's uid.
    document.allow_root_listener = uid == 0;
    document.obs_fd = obs_fd;
    // The dev policy channel's dbproxy end: the document is the
    // only way dbproxy learns the descriptor, and `dev_policy` is what makes it
    // legal. Both are `None`/`false` on every boot this function is not called
    // for, which is what keeps a production dbproxy unable to acquire it.
    document.policy_fd = policy_fd;
    document.dev_policy = policy_fd.is_some();

    let (secrets_read, secrets_write) = pipe_dev(emitter, boot.root, "secrets.pipe");
    let (events_read, events_write) = pipe_dev(emitter, boot.root, "dbproxy events pipe");
    let (stdout_read, stdout_write) = pipe_dev(emitter, boot.root, "dbproxy stdout pipe");
    let (stderr_read, stderr_write) = pipe_dev(emitter, boot.root, "dbproxy stderr pipe");
    let (ready_read, ready_write) = pipe_dev(emitter, boot.root, "dbproxy ready pipe");

    let mut keep = vec![
        secrets_read.as_raw_fd(),
        events_write.as_raw_fd(),
        ready_write.as_raw_fd(),
    ];
    keep.extend(listeners.iter().map(|(listener, _)| listener.as_raw_fd()));
    if let Some(obs) = obs_fd {
        keep.push(obs);
    }
    if let Some(policy) = policy_fd {
        keep.push(policy);
    }

    let child = ChildIo {
        stdout: Some(stdout_write),
        stderr: Some(stderr_write),
        keep,
        limits: dbproxy_limits(boot.config),
        working_dir: None,
    };

    let forked = match crate::forking::fork(None) {
        Ok(fork) => fork,
        Err(err) => fail_with_root(emitter, boot.root, &format!("fork: {err}")),
    };
    match forked {
        Fork::Parent(pid) => {
            drop(secrets_read);
            drop(events_write);
            drop(ready_write);
            drop(child);
            drop(listeners);

            let mut secrets = std::fs::File::from(secrets_write);
            if let Err(err) = write_config(&document, &mut secrets) {
                fail_with_root(emitter, boot.root, &format!("secrets.pipe: {err}"));
            }
            drop(secrets);

            // `§1.2`: a line only if the wait is actually slow — a ready byte in
            // the ordinary few milliseconds is not worth a stall warning above
            // the banner.
            if let Err(reason) = wait_ready_with_line(emitter, &ready_read) {
                emit_child_output(emitter, &stdout_read, Stream::Stdout);
                emit_child_output(emitter, &stderr_read, Stream::Stderr);
                fail_with_root(emitter, boot.root, &reason);
            }
            Some(DbproxyHandover {
                pid,
                events: events_read,
                stdout: stdout_read,
                stderr: stderr_read,
            })
        }
        Fork::Child => {
            let mut argv = reexec_argv(emitter, boot.host.dbproxy());
            argv.push(cstring(emitter, "--role=dbproxy"));
            argv.push(cstring(
                emitter,
                format!("--secrets-fd={}", secrets_read.as_raw_fd()),
            ));
            argv.push(cstring(
                emitter,
                format!("--events-fd={}", events_write.as_raw_fd()),
            ));
            argv.push(cstring(
                emitter,
                format!("--ready-fd={}", ready_write.as_raw_fd()),
            ));
            argv.push(cstring(
                emitter,
                format!("--seccomp={}", u8::from(boot.config.seccomp)),
            ));
            let outcome = child
                .clear_cloexec(&[])
                .and_then(|()| child.prepare())
                .and_then(|()| harden_child(Signal::KILL));
            if let Err(err) = outcome {
                fail(emitter, &format!("dbproxy child: {err}"));
            }
            let _ = set_dumpable(false);
            match current_signal_mask().and_then(restore_signal_mask_in_child) {
                Ok(()) => {}
                Err(err) => fail(emitter, &format!("dbproxy child: {err}")),
            }
            crate::coverage::flush();
            let err = exec(&program(emitter, boot.host.dbproxy()), &argv, &[]);
            fail(emitter, &format!("exec dbproxy: {err}"));
        }
    }
}

/// What one `blastit dev` boot hands the `execve` barrier (`R20`).
///
/// The fields are declared in the order the barrier has always taken them and
/// destructured back into the same locals, so the `argv`, the `keep` list and
/// every drop point below are the ones that were there before. `dbproxy`,
/// `learn` and `policy` are the only owning descriptors, and every path out of
/// [`exec_stage1_dev`] is an `execve` or an `_exit`: none of them is dropped, so
/// their order cannot close one early.
pub(super) struct DevExec<'a> {
    pub(super) boot: &'a DevBoot<'a>,
    pub(super) host_addr: std::net::IpAddr,
    pub(super) app_env: &'a BTreeMap<String, String>,
    pub(super) dbproxy: Option<DbproxyHandover>,
    pub(super) learn: Option<OwnedFd>,
    pub(super) policy: Option<OwnedFd>,
    pub(super) no_reload: bool,
}

/// Crosses the `dev` `execve` barrier into stage 1 (`R20`).
pub(super) fn exec_stage1_dev(request: DevExec<'_>) -> ! {
    let DevExec {
        boot,
        host_addr,
        app_env,
        dbproxy,
        learn,
        policy,
        no_reload,
    } = request;
    let stage1 = boot.host.stage1();
    let mut document_value = match config_document(boot.config) {
        Ok(value) => value,
        Err(message) => fail_dev_root(boot.root, &message),
    };
    // The stage-1 program prefix a reload cycle re-execs (§4.6 step 6): the
    // standalone binary, or `python -I -m blastit` for a wheel. Stage 1 is the
    // only stage that can cycle and the only one that cannot see `Host`, so
    // stage 0 records the answer once here rather than let stage 1 guess from
    // `/proc/self/exe`.
    if let Some(object) = document_value.as_object_mut() {
        let mut restart: Vec<String> = vec![stage1.program.to_string_lossy().into_owned()];
        restart.extend(
            stage1
                .prefix
                .iter()
                .map(|arg| arg.to_string_lossy().into_owned()),
        );
        object.insert(RESTART_MEMBER.to_string(), serde_json::Value::from(restart));
    }
    let document = match serde_json::to_vec(&document_value) {
        Ok(document) => document,
        Err(err) => fail_dev_root(boot.root, &format!("configuration document: {err}")),
    };
    if document.len() > MAX_CONFIG_DOCUMENT {
        fail_dev_root(
            boot.root,
            &format!(
                "the configuration document is {} bytes, more than the {MAX_CONFIG_DOCUMENT}-byte limit",
                document.len()
            ),
        );
    }
    let (config_read, config_write) = match pipe() {
        Ok(pair) => pair,
        Err(err) => fail_dev_root(boot.root, &format!("config pipe: {err}")),
    };
    let mut file = std::fs::File::from(config_write);
    if let Err(err) = file.write_all(&document) {
        fail_dev_root(boot.root, &format!("config pipe: {err}"));
    }
    drop(file);

    let mut argv = reexec_argv_dev(boot.root, stage1);
    argv.push(cstring_dev(boot.root, "--stage=1"));
    argv.push(cstring_dev(
        boot.root,
        format!("--config-fd={}", config_read.as_raw_fd()),
    ));
    argv.push(cstring_dev(
        boot.root,
        format!("--dev-root={}", boot.root.path().display()),
    ));
    argv.push(cstring_dev(boot.root, format!("--dev-host={host_addr}")));
    let mut keep = vec![config_read.as_raw_fd()];
    if let Some(dbproxy) = &dbproxy {
        argv.push(cstring_dev(
            boot.root,
            format!("--dbproxy-pid={}", dbproxy.pid.as_raw()),
        ));
        for (flag, fd) in [
            ("--dbproxy-events-fd", &dbproxy.events),
            ("--dbproxy-stdout-fd", &dbproxy.stdout),
            ("--dbproxy-stderr-fd", &dbproxy.stderr),
        ] {
            argv.push(cstring_dev(boot.root, format!("{flag}={}", fd.as_raw_fd())));
            keep.push(fd.as_raw_fd());
        }
    }
    if let Some(obs) = &learn {
        argv.push(cstring_dev(
            boot.root,
            format!("--dev-obs-fd={}", obs.as_raw_fd()),
        ));
        keep.push(obs.as_raw_fd());
    }
    // Design §2.4: the two pinned descriptors cross as numbers, and only these
    // two lose `FD_CLOEXEC` for this `execve` — stage 1 re-sets it at once.
    if let Some(python) = &boot.config.python {
        let (lib, shim) = python.fds();
        argv.push(cstring_dev(boot.root, format!("--py-lib-fd={lib}")));
        argv.push(cstring_dev(boot.root, format!("--py-shim-fd={shim}")));
        keep.push(lib);
        keep.push(shim);
    }
    // The dev policy channel's stage-1 end: the supervisor writes
    // the document a `Blastfile` save produced and waits for the one-byte ack,
    // and carries this descriptor into the reload adoption document.
    if let Some(policy) = &policy {
        argv.push(cstring_dev(
            boot.root,
            format!("--dev-policy-fd={}", policy.as_raw_fd()),
        ));
        keep.push(policy.as_raw_fd());
    }
    // `--no-reload` is the user's flag and stage 1 is where the watcher would be
    // built, so this is the one token that carries it across the `execve`
    // (§4.1: off means no group, no mark, no hook, no report socket).
    if no_reload {
        argv.push(cstring_dev(boot.root, "--dev-reload=off"));
    }
    for fd in &keep {
        // SAFETY: every descriptor in `keep` is one this function created and
        // still owns.
        let borrowed = unsafe { BorrowedFd::borrow_raw(*fd) };
        if let Err(err) = set_cloexec(borrowed, false) {
            fail_dev_root(boot.root, &format!("config pipe: {err}"));
        }
    }

    let env = stage1_env(app_env);
    crate::coverage::flush();
    let err = exec(&cstring_dev(boot.root, &stage1.program), &argv, &env);
    fail_dev_root(boot.root, &format!("exec stage 1: {err}"))
}
