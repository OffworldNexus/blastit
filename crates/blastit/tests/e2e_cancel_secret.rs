//! The dbproxy random source fails closed (#153, `ARCHITECTURE.md` §2.2).
//!
//! Two values must be unguessable to a local view: the backend key's cancel
//! secret, which is needed before a session exists, and the name of the private
//! directory a verifying `sslmode` writes its CA bundle into at boot. Each case
//! runs the real binary's `--role=dbproxy` (the image init `execve`s for the
//! credentials-holding role), with its configuration, listener and pipes handed
//! over as init hands them, inside a user and mount namespace. In the unreadable
//! cases `/dev/urandom` is replaced by a socket node before dbproxy execs.
//!
//! An unreadable source must refuse the connection (cancel secret) or the boot
//! (CA bundle) with no key, no session and no bundle directory. A readable one
//! must carry on past the key, which shows as the upstream check that follows.
//! No seam is involved: the kernel makes the source unreadable.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

/// The universal binary, which plays the dbproxy role itself.
const BINARY: &str = env!("CARGO_BIN_EXE_blastit");

/// The random source the backend key and the bundle name are drawn from.
const URANDOM: &str = "/dev/urandom";

/// What a view is told when its key cannot be issued.
const REFUSAL_MESSAGE: &str = "dbproxy could not start this session";

/// The event reason for that refusal.
const REFUSAL_REASON: &str = "random_source_unreadable";

/// What a view is told when the upstream does not answer.
const UPSTREAM_MESSAGE: &str = "the upstream database could not be reached";

/// The prefix of the private directory a CA bundle is written into.
const BUNDLE_PREFIX: &str = "blastit-dbproxy-";

/// A real self-signed CA certificate, generated with
/// `openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1`. It is
/// public material: dbproxy only has to be handed a CA to verify against.
const CA_CERT: &str = r#"-----BEGIN CERTIFICATE-----
MIIBizCCATGgAwIBAgIUSpR+kmBHDmuQe7nyRD8Br5v9w7UwCgYIKoZIzj0EAwIw
GjEYMBYGA1UEAwwPYmxhc3RpdC10ZXN0LWNhMCAXDTI2MTIwNDEwNDMxMloYDzIx
MjYxMTEwMTA0MzEyWjAaMRgwFgYDVQQDDA9ibGFzdGl0LXRlc3QtY2EwWTATBgcq
hkjOPQIBBggqhkjOPQMBBwNCAAQxzJFLqZ/vQt2uULRoAA/glXASClKxQgzy1NvJ
HCT4ObftnrQJQPJZwHaeFfHHm36WJIRNPcHjvD3sjfJ0vbtko1MwUTAdBgNVHQ4E
FgQUrSycXgmVbQCkowHD2+86PnMYOXswHwYDVR0jBBgwFoAUrSycXgmVbQCkowHD
2+86PnMYOXswDwYDVR0TAQH/BAUwAwEB/zAKBggqhkjOPQQDAgNIADBFAiEAzv02
Z6amWVrBZt532xKKFOuf2GpI33XMwmXrTkbbAMcCIGGxLV9YLhiFUZrnFsMW+YXc
7/pHUpoH6XjaCYcy5b+4
-----END CERTIFICATE-----
"#;

/// Panics unless this host gives an unprivileged process both namespace forms.
///
/// A host without one fails these cases loudly rather than passing them
/// vacuously: they cannot prove anything without the namespace.
fn require_mount_namespace() {
    for mapping in [namespace_mapping(true), namespace_mapping(false)] {
        let detail = match Command::new("unshare")
            .args(["--user", mapping, "--mount", "--", "true"])
            .output()
        {
            Ok(output) if output.status.success() => continue,
            Ok(output) => String::from_utf8_lossy(&output.stderr)
                .trim()
                .replace('\n', " "),
            Err(err) => err.to_string(),
        };
        panic!(
            "`unshare --user {mapping} --mount` is unavailable on this host, \
             so the namespace-based cases cannot run: {detail}"
        );
    }
}

/// The namespace mapping a case runs under.
///
/// A bind mount over `/dev/urandom` needs root inside the namespace, so the
/// unreadable cases map root. Those refuse before the uid check that compares
/// credentials, so the mapping does not matter to them. The readable case maps
/// the caller's own uid, because its credential check does run.
fn namespace_mapping(bind_source: bool) -> &'static str {
    if bind_source {
        "--map-root-user"
    } else {
        "--map-current-user"
    }
}

/// Binds `$1` over `/dev/urandom` when it is non-empty, then `exec`s the rest.
/// A bind the host refuses stops the boot with 97, never with the real source.
const BIND_RANDOM_SOURCE_THEN_EXEC: &str =
    r#"if [ -n "$1" ]; then mount --bind "$1" /dev/urandom || exit 97; fi; shift; exec "$@""#;

/// A fresh, empty scratch directory for one case.
fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("blastit-cancel-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("a scratch directory");
    dir
}

/// The listener a view connects to, with credentials passing on as init binds it.
fn bind_listener(dir: &Path) -> (UnixListener, PathBuf) {
    let path = dir.join("db.sock");
    let listener = UnixListener::bind(&path).expect("a listener socket");
    rustix::net::sockopt::set_socket_passcred(&listener, true)
        .expect("SO_PASSCRED on the listener");
    (listener, path)
}

/// A port nothing listens on: bound once to learn a free number, then released.
fn closed_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .expect("a free port")
        .local_addr()
        .expect("its address")
        .port()
}

/// One case's inputs to dbproxy's boot.
struct Plan<'a> {
    /// The listener init would have bound for the view.
    listener: &'a UnixListener,
    /// The port of the upstream; nothing listens there.
    upstream_port: u16,
    /// What is bound over `/dev/urandom`, or `None` for the host's own source.
    source: Option<&'a Path>,
    /// A CA bundle to verify the upstream against, which makes the boot write one.
    ca_cert: Option<&'a str>,
    /// The directory `TMPDIR` names, where a CA bundle directory would appear.
    tmp: &'a Path,
}

/// The configuration init writes: one proxy and one listener for this test's
/// uid. With a CA the proxy verifies (`verify-ca`), so the boot needs a bundle.
fn configuration(plan: &Plan<'_>) -> Vec<u8> {
    let uid = rustix::process::getuid().as_raw();
    let (sslmode, ca_cert) = match plan.ca_cert {
        Some(pem) => ("verify-ca", serde_json::Value::from(pem)),
        None => ("disable", serde_json::Value::Null),
    };
    serde_json::to_vec(&serde_json::json!({
        "proxies": [{
            "name": "db",
            "host": "127.0.0.1",
            "port": plan.upstream_port,
            "user": "app",
            "password": "not-a-real-secret",
            "database": "app",
            "sslmode": sslmode,
            "ca_cert": ca_cert,
            "options": [],
            "max_connections": 4
        }],
        "listeners": [{
            "fd": plan.listener.as_raw_fd(),
            "route": "app",
            "proxy": "db",
            "uid": uid,
            "queries": [],
            "transaction_control": false
        }]
    }))
    .expect("the configuration as JSON")
}

/// dbproxy as started by the test, and the events pipe it writes to.
struct Dbproxy {
    child: Child,
    events: std::io::PipeReader,
}

/// Starts `--role=dbproxy` under `unshare` and waits for its ready byte.
///
/// The ready byte is written before the listeners are set up, so a boot that is
/// refused afterwards still reports ready; callers that expect a refusal wait
/// for the exit with [`exit_status`].
fn start_dbproxy(plan: &Plan<'_>) -> Dbproxy {
    let (secrets_read, mut secrets_write) = std::io::pipe().expect("a secrets pipe");
    let (events_read, events_write) = std::io::pipe().expect("an events pipe");
    let (mut ready_read, ready_write) = std::io::pipe().expect("a ready pipe");
    let listener_fd = plan.listener.as_raw_fd();

    let config = configuration(plan);
    let length = u32::try_from(config.len()).expect("a short configuration");
    secrets_write
        .write_all(&length.to_be_bytes())
        .and_then(|()| secrets_write.write_all(&config))
        .expect("the configuration over the secrets pipe");
    drop(secrets_write);

    let (secrets_fd, events_fd, ready_fd) = (
        secrets_read.as_raw_fd(),
        events_write.as_raw_fd(),
        ready_write.as_raw_fd(),
    );
    let inherited = [secrets_fd, events_fd, ready_fd, listener_fd];
    let mut command = Command::new("unshare");
    command
        .args([
            "--user",
            namespace_mapping(plan.source.is_some()),
            "--mount",
            "--",
            "sh",
            "-c",
            BIND_RANDOM_SOURCE_THEN_EXEC,
            "blastit-urandom",
        ])
        .arg(plan.source.unwrap_or(Path::new("")))
        .arg(BINARY)
        .arg("--role=dbproxy")
        .arg("--seccomp=0")
        .arg(format!("--secrets-fd={secrets_fd}"))
        .arg(format!("--events-fd={events_fd}"))
        .arg(format!("--ready-fd={ready_fd}"))
        .env("TMPDIR", plan.tmp)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    // SAFETY: between `fork` and `exec` only `fcntl` runs, which is
    // async-signal-safe. It clears close-on-exec on the descriptors this child
    // must inherit; the parent's copies keep theirs.
    unsafe {
        command.pre_exec(move || {
            for fd in inherited {
                let flags = libc::fcntl(fd, libc::F_GETFD);
                if flags < 0 || libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    let child = command.spawn().expect("spawn `unshare`");
    drop((secrets_read, events_write, ready_write));

    let mut ready = [0u8; 1];
    let dbproxy = Dbproxy {
        child,
        events: events_read,
    };
    if ready_read.read_exact(&mut ready).is_err() {
        let (stderr, _) = stop(dbproxy);
        panic!("dbproxy never reported ready; its stderr:\n{stderr}");
    }
    dbproxy
}

/// Waits for dbproxy to exit on its own, which a refused boot does.
fn exit_status(child: &mut Child) -> ExitStatus {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(status) = child.try_wait().expect("the child's state") {
            return status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!("dbproxy kept running after its boot should have been refused");
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// A protocol 3.0 startup packet naming a user and a database, and nothing else.
fn startup_packet() -> Vec<u8> {
    let mut body = 196_608u32.to_be_bytes().to_vec();
    for (name, value) in [("user", "app"), ("database", "app")] {
        body.extend_from_slice(name.as_bytes());
        body.push(0);
        body.extend_from_slice(value.as_bytes());
        body.push(0);
    }
    body.push(0);
    let length = u32::try_from(body.len() + 4).expect("a short packet");
    let mut packet = length.to_be_bytes().to_vec();
    packet.extend_from_slice(&body);
    packet
}

/// Sends a startup packet and returns every byte dbproxy writes back before it
/// closes the connection or the read deadline passes.
fn startup_reply(path: &Path) -> Vec<u8> {
    let mut stream = UnixStream::connect(path).expect("connect to the view's socket");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("a read deadline");
    stream
        .write_all(&startup_packet())
        .expect("the startup packet");
    let mut reply = Vec::new();
    // A deadline or a reset both end the reply; what arrived is what is checked.
    let _ = stream.read_to_end(&mut reply);
    reply
}

/// The `(tag, body)` of each whole message in `reply`.
fn messages(reply: &[u8]) -> Vec<(u8, &[u8])> {
    let mut rest = reply;
    let mut out = Vec::new();
    while !rest.is_empty() {
        assert!(rest.len() >= 5, "a reply cut short: {reply:?}");
        let length = u32::from_be_bytes([rest[1], rest[2], rest[3], rest[4]]) as usize;
        assert!(
            length >= 4 && rest.len() > length,
            "a reply cut short: {reply:?}"
        );
        out.push((rest[0], &rest[5..(length + 1)]));
        rest = &rest[(length + 1)..];
    }
    out
}

/// Stops dbproxy and returns what it wrote to stderr and to its events pipe.
fn stop(dbproxy: Dbproxy) -> (String, String) {
    let Dbproxy {
        mut child,
        mut events,
    } = dbproxy;
    let _ = child.kill();
    let _ = child.wait();
    let mut stderr = String::new();
    if let Some(mut pipe) = child.stderr.take() {
        let _ = pipe.read_to_string(&mut stderr);
    }
    let mut log = String::new();
    let _ = events.read_to_string(&mut log);
    (stderr, log)
}

/// A source that is a socket node: opening it fails.
fn socket_node(path: &Path) {
    drop(UnixListener::bind(path).expect("a socket node"));
}

/// A source that opens and yields no bytes.
fn empty_file(path: &Path) {
    std::fs::File::create(path).expect("an empty source");
}

/// Whether `text` holds a run of five or more digits, the shape a clock or a
/// process id would leave in a refusal.
fn has_long_digit_run(text: &str) -> bool {
    text.split(|c: char| !c.is_ascii_digit())
        .any(|run| run.len() >= 5)
}

/// The names in `tmp` that a CA bundle directory would have.
fn bundle_directories(tmp: &Path) -> Vec<String> {
    std::fs::read_dir(tmp)
        .expect("the temporary directory")
        .map(|entry| entry.expect("a temporary entry").file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| name.starts_with(BUNDLE_PREFIX))
        .collect()
}

/// Refuses the connection when the random source is unreadable: one
/// ErrorResponse and nothing else, dbproxy's fixed wording, the source named on
/// stderr, and the refusal event. `make_source` builds the unreadable node.
fn refuses_the_connection_without_a_source(tag: &str, make_source: fn(&Path)) {
    require_mount_namespace();
    let dir = scratch_dir(tag);
    let source = dir.join("urandom");
    make_source(&source);
    let tmp = dir.join("tmp");
    std::fs::create_dir_all(&tmp).expect("a temporary directory");
    let (listener, path) = bind_listener(&dir);
    let plan = Plan {
        listener: &listener,
        upstream_port: closed_port(),
        source: Some(&source),
        ca_cert: None,
        tmp: &tmp,
    };

    let dbproxy = start_dbproxy(&plan);
    let reply = startup_reply(&path);
    let (stderr, log) = stop(dbproxy);

    let frames = messages(&reply);
    let tags: Vec<u8> = frames.iter().map(|(tag, _)| *tag).collect();
    assert_eq!(
        tags,
        vec![b'E'],
        "a refused view gets one ErrorResponse and no session, so no backend key was issued: {reply:?}"
    );
    let body = String::from_utf8_lossy(frames[0].1);
    assert!(
        body.contains(REFUSAL_MESSAGE),
        "the view gets dbproxy's fixed refusal: {body}"
    );

    let refusal = stderr
        .lines()
        .find(|line| line.starts_with("blastit: dbproxy: "))
        .unwrap_or_else(|| panic!("dbproxy does not name the random source:\n{stderr}"));
    assert!(
        refusal.contains(&format!("cannot read the random source {URANDOM}")),
        "the refusal names {URANDOM}: {refusal}"
    );
    assert!(
        !has_long_digit_run(refusal),
        "the refusal carries no clock or pid digits: {refusal}"
    );
    assert!(
        log.contains(REFUSAL_REASON),
        "the event records the refusal: {log}"
    );
}

/// `/dev/urandom` that is a socket node refuses the connection: `open` fails.
#[test]
fn dbproxy_refuses_the_connection_when_urandom_is_a_socket_node() {
    refuses_the_connection_without_a_source("socket-node", socket_node);
}

/// `/dev/urandom` that yields no bytes refuses the connection: `read` ends early.
#[test]
fn dbproxy_refuses_the_connection_when_urandom_yields_no_bytes() {
    refuses_the_connection_without_a_source("empty-file", empty_file);
}

/// A CA bundle's directory name is drawn from the same source. With
/// `/dev/urandom` unreadable, a verifying proxy's boot is refused before it
/// writes anything: non-zero exit, `/dev/urandom` named on stderr, no clock or
/// pid digits, and no bundle directory in the temporary directory.
#[test]
fn dbproxy_refuses_the_boot_when_the_ca_bundle_name_cannot_be_drawn() {
    require_mount_namespace();
    let dir = scratch_dir("ca-bundle");
    let source = dir.join("urandom");
    socket_node(&source);
    let tmp = dir.join("tmp");
    std::fs::create_dir_all(&tmp).expect("a temporary directory");
    let (listener, _path) = bind_listener(&dir);
    let plan = Plan {
        listener: &listener,
        upstream_port: closed_port(),
        source: Some(&source),
        ca_cert: Some(CA_CERT),
        tmp: &tmp,
    };

    let mut dbproxy = start_dbproxy(&plan);
    let status = exit_status(&mut dbproxy.child);
    let (stderr, _log) = stop(dbproxy);

    assert_eq!(status.code(), Some(1), "a refused boot exits 1:\n{stderr}");
    assert!(
        stderr.contains(&format!("cannot read the random source {URANDOM}")),
        "the refusal names {URANDOM}:\n{stderr}"
    );
    assert!(
        !has_long_digit_run(&stderr),
        "the refusal carries no clock or pid digits:\n{stderr}"
    );
    let bundles = bundle_directories(&tmp);
    assert!(
        bundles.is_empty(),
        "a refused boot leaves no bundle directory behind: {bundles:?}"
    );
}

/// A readable `/dev/urandom` issues the key and the session carries on to the
/// upstream check, which the closed port then fails.
#[test]
fn dbproxy_issues_its_key_from_a_readable_urandom() {
    require_mount_namespace();
    let dir = scratch_dir("readable");
    let tmp = dir.join("tmp");
    std::fs::create_dir_all(&tmp).expect("a temporary directory");
    let (listener, path) = bind_listener(&dir);
    let plan = Plan {
        listener: &listener,
        upstream_port: closed_port(),
        source: None,
        ca_cert: None,
        tmp: &tmp,
    };

    let dbproxy = start_dbproxy(&plan);
    let reply = startup_reply(&path);
    let (stderr, log) = stop(dbproxy);

    // pregresql may announce the trust method before the upstream check fails;
    // what the view ends on is the upstream's refusal.
    let frames = messages(&reply);
    let (last_tag, last_body) = frames
        .last()
        .unwrap_or_else(|| panic!("the view got no reply at all"));
    assert_eq!(*last_tag, b'E', "the upstream check refuses: {reply:?}");
    let body = String::from_utf8_lossy(last_body);
    assert!(
        body.contains(UPSTREAM_MESSAGE),
        "the session got past the key to the upstream check: {body}"
    );
    assert!(
        !stderr.contains(URANDOM),
        "a readable source writes nothing about itself:\n{stderr}"
    );
    assert!(
        log.contains("upstream_unreachable") && !log.contains(REFUSAL_REASON),
        "the event is the upstream refusal, not the random-source one: {log}"
    );
}
