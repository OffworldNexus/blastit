//! A reload that stops the scheduler must not strand a request queued behind
//! the one busy worker: that request is answered, and no client waits out its
//! read timeout (bug #318).
//!
//! One `blastit dev` boot with a single worker slot (`BLASTIT_MAX_WORKERS=1`).
//! Request A holds that slot inside the app until the test releases it, and
//! request B is admitted behind it and waits. A save starts the reload cycle.
//! The scheduler's own `process.retired` (reason `reload`) for the idle worker
//! of another route is the proof it received the reload while A still holds
//! the slot. Releasing A lets the cycle finish, and B must then get an answer:
//! `200` from the replacement image, or `503` with `Retry-After`, well before
//! its client gives up. Every wait is a deadline on an observable event or file.
//!
//! The exec window (bug #323) is covered too. Once B is answered, several
//! clients keep asking `GET /app/after` while the image is re-executed, until
//! the replacement serves one. Every request accepted in that window must be
//! answered within `ANSWER_BOUND`, by the old image's drain (`503` with
//! `Retry-After`) or by the replacement (`200`): none may be lost. A refused
//! connection, a request with no answer or any other status fails the test,
//! and the probe timeline names the request.

#![allow(clippy::unwrap_used, clippy::expect_used)]
#![cfg(feature = "python")]

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[path = "common/exec.rs"]
#[allow(dead_code)]
mod exec;

#[path = "common/ports.rs"]
mod ports;

#[path = "common/project.rs"]
mod project;

use blastit_testkit::{child, wait};
use ports::{PORT_ATTEMPTS, boot_on_ports, free_port, lost_the_port};
use project::Project;

/// The binary cargo built for this suite.
const BINARY: &str = env!("CARGO_BIN_EXE_blastit");

/// How long a boot may take to answer, or to be refused.
const BOOT_TIMEOUT: Duration = Duration::from_secs(30);

/// How long the queued request may take to be answered once its worker is
/// released. Far below the client read timeout, which is what the bug was.
const ANSWER_BOUND: Duration = Duration::from_secs(10);

/// The client's own read timeout: the wait the bug used to end in.
const READ_TIMEOUT: Duration = Duration::from_secs(20);

/// How many clients keep asking across the exec window, so a request accepted
/// while the scheduler is replaced cannot hide behind a later one.
const CLIENTS: usize = 4;

/// Two routes: `app` holds the worker under test, `other` gives the scheduler
/// an idle worker whose retirement is the reload's observable footprint.
const MANIFEST: &str = "\
app \"app\"
entrypoint python \"app:app\" {
    preload \"models\"
}

view app GET \"/app/*\" {}

view other GET \"/other/*\" {}
";

/// The app. `/app/block` announces itself in `entered` and then waits for
/// `release`; every other request answers with the preloaded version.
fn app_source(entered: &Path, release: &Path) -> String {
    format!(
        r#"import os
import time

import models

ENTERED = "{entered}"
RELEASE = "{release}"


def app(environ, start_response):
    if environ.get("PATH_INFO", "/").endswith("/block"):
        open(ENTERED, "w").close()
        while not os.path.exists(RELEASE):
            time.sleep(0.01)
    body = ("reload:%s\n" % models.VERSION).encode()
    start_response("200 OK", [("Content-Type", "text/plain"),
                              ("Content-Length", str(len(body)))])
    return [body]
"#,
        entered = entered.display(),
        release = release.display(),
    )
}

/// One parsed response with its head, so `Retry-After` can be read.
struct Raw {
    status: u16,
    head: String,
    body: String,
}

impl Raw {
    fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().skip(1).find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.trim().eq_ignore_ascii_case(name).then(|| value.trim())
        })
    }
}

/// One request on its own connection, or `None` when no answer arrives: a
/// refused connection, a reset, or a read that outlives [`READ_TIMEOUT`].
fn fetch(port: u16, method: &str, path: &str) -> Option<Raw> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).ok()?;
    stream.set_read_timeout(Some(READ_TIMEOUT)).ok()?;
    let request =
        format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).ok()?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).ok()?;
    let split = raw.windows(4).position(|window| window == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let status = head
        .lines()
        .next()?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()?;
    let body = String::from_utf8_lossy(&raw[split + 4..]).into_owned();
    Some(Raw { status, head, body })
}

/// One request across the exec window: when it was sent, how long its answer
/// took, and the answer (`None`: nothing came back within the client timeout).
struct Probe {
    sent: Duration,
    took: Duration,
    answer: Option<Raw>,
}

/// Whether an answer is one a reload may owe a request: the replacement
/// image's own `200`, or a `503` that names when to retry.
fn is_reload_answer(answer: &Raw) -> bool {
    match answer.status {
        200 => answer.body.contains("reload:2"),
        503 => answer
            .header("Retry-After")
            .and_then(|value| value.parse::<u64>().ok())
            .is_some_and(|seconds| seconds >= 1),
        _ => false,
    }
}

/// Asks `/app/after` until the replacement image serves it, recording every
/// answer. It stops at the first request that is refused, lost or answered
/// with anything a reload may not owe, so the failure names that request.
fn probe_until(port: u16, origin: Instant, served: &AtomicBool, deadline: Instant) -> Vec<Probe> {
    let mut probes = Vec::new();
    while !served.load(Ordering::Acquire) && Instant::now() < deadline {
        let sent = Instant::now();
        let answer = fetch(port, "GET", "/app/after");
        let took = sent.elapsed();
        let replaced = answer
            .as_ref()
            .is_some_and(|answer| answer.status == 200 && answer.body.contains("reload:2"));
        let accepted = answer.as_ref().is_some_and(is_reload_answer);
        probes.push(Probe {
            sent: sent.duration_since(origin),
            took,
            answer,
        });
        if replaced {
            served.store(true, Ordering::Release);
        }
        if !accepted {
            break;
        }
    }
    probes
}

/// One line per probe: when it was sent, and what came back after how long.
fn timeline(probes: &[Probe]) -> String {
    probes
        .iter()
        .map(|probe| {
            let outcome = match &probe.answer {
                Some(answer) => format!("answered {}", answer.status),
                None => "no answer".to_string(),
            };
            format!("  sent +{:?}: {outcome} after {:?}", probe.sent, probe.took)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The environment every boot runs under: empty, plus the loader variables the
/// embedded CPython needs, as the other `blastit dev` suites set them.
fn dev_command(dir: &Path, port: u16, extra: &[(String, String)]) -> Command {
    let mut command = Command::new(BINARY);
    command
        .arg("dev")
        .arg("--port")
        .arg(port.to_string())
        .current_dir(dir)
        .env_clear()
        .env("BLASTIT_MEM_HIGH_WATERMARK", "100")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    exec::inherit(&mut command, &["LD_LIBRARY_PATH", "HOME", "TMPDIR", "PATH"]);
    if let Some(shim) = python_shim_dir() {
        command.env("BLASTIT_PY_SHIM_DIR", shim);
    }
    for (name, value) in extra {
        command.env(name, value);
    }
    command
}

/// `target/py-sapi`, where `make py-sapi` writes the per-minor CPython shims.
fn python_shim_dir() -> Option<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/py-sapi");
    dir.is_dir().then_some(dir)
}

/// Copies every line of `pipe` into `into`, until the pipe ends.
fn collect(
    pipe: impl std::io::Read + Send + 'static,
    into: Arc<Mutex<Vec<String>>>,
) -> JoinHandle<()> {
    std::thread::spawn(move || {
        use std::io::BufRead;
        for line in std::io::BufReader::new(pipe).lines() {
            let Ok(line) = line else { break };
            into.lock().expect("a stream buffer").push(line);
        }
    })
}

/// How one launch's wait for `ready` ended.
enum Settled {
    Ready,
    /// The child exited having lost its port to another process.
    LostThePort,
    Exited(ExitStatus),
    Waiting,
}

/// A running `blastit dev` with both of its streams collected line by line.
struct Boot {
    dir: PathBuf,
    extra: Vec<(String, String)>,
    child: Child,
    port: u16,
    stdout: Arc<Mutex<Vec<String>>>,
    stderr: Arc<Mutex<Vec<String>>>,
    readers: Vec<JoinHandle<()>>,
}

impl Boot {
    fn start(dir: &Path, extra: &[(&str, &str)]) -> Self {
        let extra = extra
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        Self::launch(dir.to_path_buf(), extra, free_port())
    }

    fn launch(dir: PathBuf, extra: Vec<(String, String)>, port: u16) -> Self {
        let mut child = dev_command(&dir, port, &extra)
            .spawn()
            .expect("spawn `blastit dev`");
        let stdout = Arc::new(Mutex::new(Vec::new()));
        let stderr = Arc::new(Mutex::new(Vec::new()));
        let readers = vec![
            collect(
                child.stdout.take().expect("the boot's stdout"),
                Arc::clone(&stdout),
            ),
            collect(
                child.stderr.take().expect("the boot's stderr"),
                Arc::clone(&stderr),
            ),
        ];
        Self {
            dir,
            extra,
            child,
            port,
            stdout,
            stderr,
            readers,
        }
    }

    /// Waits for the readers of a reaped child to reach end of file, so the
    /// transcript is complete. Bounded, so a grandchild that still holds a pipe
    /// cannot wedge the wait.
    fn drain_readers(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(1);
        while Instant::now() < deadline && !self.readers.iter().all(JoinHandle::is_finished) {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Stops a launch that lost its port to another process, and starts it
    /// again on `port`.
    fn relaunch(&mut self, port: u16) {
        let _ = self.child.kill();
        let _ = child::wait_or_kill(&mut self.child, wait::PATIENCE);
        self.drain_readers();
        *self = Self::launch(self.dir.clone(), self.extra.clone(), port);
    }

    /// Waits until `ready` holds, or the child exits, or [`BOOT_TIMEOUT`] passes.
    fn await_ready(&mut self, ready: &impl Fn(&Boot) -> bool) -> Settled {
        let deadline = Instant::now() + BOOT_TIMEOUT;
        loop {
            if ready(&*self) {
                return Settled::Ready;
            }
            if let Ok(Some(status)) = self.child.try_wait() {
                self.drain_readers();
                return if lost_the_port(&self.text()) {
                    Settled::LostThePort
                } else {
                    Settled::Exited(status)
                };
            }
            if Instant::now() >= deadline {
                return Settled::Waiting;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    /// Waits until `ready` holds, or panics with what the boot said. The first
    /// attempt is the launch already running; a launch that lost its port is
    /// relaunched on the next port [`boot_on_ports`] takes, so the retry is the
    /// shared helper's.
    fn wait_until(&mut self, what: &str, ready: impl Fn(&Boot) -> bool) {
        let mut running = Some(self.port);
        let last = boot_on_ports(
            || running.take().unwrap_or_else(free_port),
            |port| {
                if port != self.port {
                    self.relaunch(port);
                }
                self.await_ready(&ready)
            },
            |settled| matches!(settled, Settled::LostThePort),
        );
        match last {
            Settled::Ready => {}
            Settled::LostThePort => panic!(
                "`blastit dev` could not bind port {} in {PORT_ATTEMPTS} attempts \
                 (EADDRINUSE): a harness isolation failure, not a `{what}` failure:\n{}",
                self.port,
                self.text()
            ),
            Settled::Exited(status) => panic!(
                "`blastit dev` exited before it could {what} ({status}):\n{}",
                self.text()
            ),
            Settled::Waiting => panic!(
                "`blastit dev` did not {what} within {BOOT_TIMEOUT:?}:\n{}",
                self.text()
            ),
        }
    }

    /// The boot's whole transcript: stdout, then stderr.
    fn text(&self) -> String {
        let stdout = self.stdout.lock().expect("the stdout buffer").join("\n");
        let stderr = self.stderr.lock().expect("the stderr buffer").join("\n");
        format!("{stdout}\n{stderr}")
    }

    /// Every stdout line that parses as a JSON event.
    fn events(&self) -> Vec<serde_json::Value> {
        self.stdout
            .lock()
            .expect("the stdout buffer")
            .iter()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    /// Every event named `name`, in the order the boot printed them.
    fn events_named(&self, name: &str) -> Vec<serde_json::Value> {
        self.events()
            .into_iter()
            .filter(|event| event["event"] == name)
            .collect()
    }

    /// Waits for the first `name` event whose text names `needle`.
    fn wait_event_mentioning(&mut self, name: &str, needle: &str) {
        self.wait_until(&format!("announce `{name}` naming {needle}"), |boot| {
            boot.events()
                .iter()
                .any(|event| event["event"] == name && event.to_string().contains(needle))
        });
    }

    /// One request on the boot's port, or `None` while it does not answer.
    fn fetch(&self, method: &str, path: &str) -> Option<Raw> {
        fetch(self.port, method, path)
    }

    /// One `GET` that must be answered.
    fn get(&self, path: &str) -> Raw {
        self.fetch("GET", path).unwrap_or_else(|| {
            panic!(
                "no answer to GET {path} on 127.0.0.1:{}:\n{}",
                self.port,
                self.text()
            )
        })
    }
}

impl Drop for Boot {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = child::wait_or_kill(&mut self.child, wait::PATIENCE);
        }
    }
}

/// A request queued behind a busy worker is answered when a reload stops the
/// scheduler, instead of hanging until its client gives up (bug #318).
#[test]
fn a_request_queued_when_a_reload_stops_the_scheduler_is_answered() {
    let project = Project::new("reload-queue");
    let entered = project.path("entered");
    let release = project.path("release");
    project.write("Blastfile", MANIFEST);
    project.write("app.py", app_source(&entered, &release));
    project.write("models.py", "VERSION = 1\n");
    let mut boot = Boot::start(
        &project.dir,
        &[("BLASTIT_LOG_FORMAT", "json"), ("BLASTIT_MAX_WORKERS", "1")],
    );

    boot.wait_until("answer /other/warm", |boot| {
        boot.fetch("GET", "/other/warm").is_some()
    });
    boot.wait_until("announce ready", |boot| {
        boot.events().iter().any(|event| event["event"] == "ready")
    });
    // `other`'s one worker answers and then sits idle, so the reload retires it:
    // that retirement is the scheduler's own record that it got the reload.
    let warm = boot.get("/other/warm");
    assert_eq!(warm.status, 200, "the warm-up answers:\n{}", boot.text());

    // A takes the only worker slot and stays in the app until released.
    let port = boot.port;
    let holder = std::thread::spawn(move || fetch(port, "GET", "/app/block"));
    boot.wait_until("start the blocking request", |_| entered.exists());

    // B is admitted while A holds the slot, so it waits behind it.
    let (answers, queued) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = answers.send(fetch(port, "GET", "/app/queued"));
    });

    // The save: a module change starts the reload cycle while A is in flight.
    std::fs::write(project.path("models.py"), "VERSION = 2\n").expect("the changed module");
    boot.wait_event_mentioning("dev.reload", "models.py");
    boot.wait_until("retire the idle worker on the reload", |boot| {
        boot.events()
            .iter()
            .any(|event| event["event"] == "process.retired" && event["reason"] == "reload")
    });
    assert!(
        matches!(queued.try_recv(), Err(TryRecvError::Empty)),
        "B was answered while A still held the only worker:\n{}",
        boot.text()
    );

    // Release A: its view is stale, so it retires at `DONE` and the cycle stops
    // the scheduler with B still queued.
    std::fs::write(&release, b"released\n").expect("the release");
    let held = holder
        .join()
        .expect("request A's thread")
        .expect("request A is answered");
    assert_eq!(
        held.status, 200,
        "A is answered by its own worker: {}",
        held.body
    );

    let answer = match queued.recv_timeout(ANSWER_BOUND) {
        Ok(Some(answer)) => answer,
        Ok(None) => panic!(
            "request B's connection ended without an answer after the reload:\n{}",
            boot.text()
        ),
        Err(_) => panic!(
            "request B was not answered within {ANSWER_BOUND:?} of its worker being released: \
             the reload stopped the scheduler with B still queued:\n{}",
            boot.text()
        ),
    };
    match answer.status {
        503 => {
            let retry = answer
                .header("Retry-After")
                .and_then(|value| value.parse::<u64>().ok());
            assert!(
                retry.is_some_and(|seconds| seconds >= 1),
                "a 503 names when to retry: {}",
                answer.head
            );
        }
        200 => assert!(
            answer.body.contains("reload:2"),
            "a 200 comes from the replacement image: {}",
            answer.body
        ),
        other => panic!("B answered {other}, not 200 or 503:\n{}", answer.head),
    }

    // Every request accepted across the exec window must be answered within
    // `ANSWER_BOUND`: by the old image's drain (`503`, `Retry-After`) or by the
    // replacement (`200`). Several clients keep asking until the replacement
    // serves, so a request the cycle drops cannot hide behind a later one.
    let origin = Instant::now();
    let deadline = origin + BOOT_TIMEOUT;
    let served = Arc::new(AtomicBool::new(false));
    let clients: Vec<JoinHandle<Vec<Probe>>> = (0..CLIENTS)
        .map(|_| {
            let served = Arc::clone(&served);
            std::thread::spawn(move || probe_until(port, origin, &served, deadline))
        })
        .collect();
    let probes: Vec<Probe> = clients
        .into_iter()
        .flat_map(|client| client.join().expect("a client thread"))
        .collect();
    for probe in &probes {
        let Some(answer) = &probe.answer else {
            panic!(
                "GET /app/after sent at +{:?} got no answer within {READ_TIMEOUT:?}:\n{}\n{}",
                probe.sent,
                timeline(&probes),
                boot.text()
            );
        };
        assert!(
            is_reload_answer(answer),
            "GET /app/after sent at +{:?} got {} that a reload may not owe:\n{}\n{}",
            probe.sent,
            answer.status,
            answer.head,
            timeline(&probes)
        );
        assert!(
            probe.took <= ANSWER_BOUND,
            "GET /app/after sent at +{:?} was answered after {:?}, past {ANSWER_BOUND:?}:\n{}\n{}",
            probe.sent,
            probe.took,
            timeline(&probes),
            boot.text()
        );
    }
    assert!(
        served.load(Ordering::Acquire),
        "the replacement image never served /app/after within {BOOT_TIMEOUT:?}:\n{}\n{}",
        timeline(&probes),
        boot.text()
    );
    assert!(
        boot.child.try_wait().expect("the boot's state").is_none(),
        "the boot exited after the reload:\n{}",
        boot.text()
    );
    assert!(
        !boot.text().contains("-died"),
        "the reload's stop of the scheduler is expected, not a death:\n{}",
        boot.text()
    );
}

/// The manifest with one extra `view` per name: the whole file a save writes.
fn manifest_with(extra: &[&str]) -> String {
    let mut text = MANIFEST.to_string();
    for name in extra {
        text.push_str(&format!("\nview {name} GET \"/{name}/*\" {{}}\n"));
    }
    text
}

/// A save a reader cannot parse: the file stops inside the entrypoint block.
const HALF_WRITTEN: &str = "app \"app\"\nentrypoint python \"app:app\" {\n    pre";

/// How long a save made during a drain is given to reach the old image's
/// watcher before the test reads what that image did not do. The watcher
/// reports a change at most `MAX_WAIT` (250 ms) after it, so this is generous.
/// It is the one bounded observation here: a negative check cannot wait on an
/// event that must not come.
const WATCH_WINDOW: Duration = Duration::from_secs(2);

/// Whether `boot` answers `path` with a `200`.
fn serves(boot: &Boot, path: &str) -> bool {
    boot.fetch("GET", path)
        .is_some_and(|answer| answer.status == 200)
}

/// Fails if `name` reaches more than `count` events during [`WATCH_WINDOW`].
fn watch_quiet(boot: &Boot, name: &str, count: usize) {
    let deadline = Instant::now() + WATCH_WINDOW;
    while Instant::now() < deadline {
        let seen = boot.events_named(name).len();
        assert!(
            seen <= count,
            "a save made during the drain re-emitted `{name}` ({seen} events, {count} expected):\n{}",
            boot.text()
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Boots `blastit dev` on the two-route project, with request A holding the
/// `app` view inside the app. The drain of any cycle now waits for A.
fn boot_with_a_held_view(project: &Project) -> (Boot, PathBuf, JoinHandle<Option<Raw>>) {
    let entered = project.path("entered");
    let release = project.path("release");
    project.write("Blastfile", MANIFEST);
    project.write("app.py", app_source(&entered, &release));
    project.write("models.py", "VERSION = 1\n");
    let mut boot = Boot::start(&project.dir, &[("BLASTIT_LOG_FORMAT", "json")]);
    boot.wait_until("announce ready", |boot| {
        boot.events().iter().any(|event| event["event"] == "ready")
    });
    let port = boot.port;
    let holder = std::thread::spawn(move || fetch(port, "GET", "/app/block"));
    boot.wait_until("start the blocking request", |_| entered.exists());
    (boot, release, holder)
}

/// A Blastfile saved half-written while the first save's cycle drains is
/// refused by the replacement, and the first save keeps serving. The
/// replacement used to re-read the path at its boot and exit on the parse
/// error, which killed the dev tree (bug #467).
#[test]
fn a_half_written_blastfile_saved_during_the_drain_keeps_the_first_save_serving() {
    let project = Project::new("reload-half-save");
    let (mut boot, release, holder) = boot_with_a_held_view(&project);

    // Save 1 is valid and starts the cycle; the drain now waits for A.
    std::fs::write(project.path("Blastfile"), manifest_with(&["first"])).expect("the first save");
    boot.wait_event_mentioning("dev.reload", "Blastfile");

    // Save 2 lands during the drain, half written.
    std::fs::write(project.path("Blastfile"), HALF_WRITTEN).expect("the half-written save");

    std::fs::write(&release, b"released\n").expect("the release");
    let held = holder
        .join()
        .expect("request A's thread")
        .expect("request A is answered");
    assert_eq!(
        held.status, 200,
        "A is answered by its own view: {}",
        held.body
    );

    // The replacement boots from save 1: its new route answers, and the
    // half-written file is never what it serves.
    boot.wait_until("serve the first save from the replacement", |boot| {
        serves(boot, "/first/after")
    });
    boot.wait_event_mentioning("manifest.warning", "Blastfile");
    assert_eq!(
        boot.events_named("dev.reload").len(),
        1,
        "the half-written save starts no cycle:\n{}",
        boot.text()
    );
    assert!(
        serves(&boot, "/other/after"),
        "the other route still answers:\n{}",
        boot.text()
    );
    assert!(
        boot.child.try_wait().expect("the boot's state").is_none(),
        "the dev tree died on a half-written save:\n{}",
        boot.text()
    );
}

/// A valid second save made during a drain re-emits nothing while the drain
/// runs. When the first cycle lands, the replacement sees the second save as a
/// change, and exactly one more cycle applies it (bug #467).
#[test]
fn a_valid_second_save_during_the_drain_is_applied_by_exactly_one_more_cycle() {
    let project = Project::new("reload-second-save");
    let (mut boot, release, holder) = boot_with_a_held_view(&project);

    std::fs::write(project.path("Blastfile"), manifest_with(&["first"])).expect("the first save");
    boot.wait_event_mentioning("dev.reload", "Blastfile");

    std::fs::write(
        project.path("Blastfile"),
        manifest_with(&["first", "second"]),
    )
    .expect("the second save");
    watch_quiet(&boot, "dev.reload", 1);

    std::fs::write(&release, b"released\n").expect("the release");
    let held = holder
        .join()
        .expect("request A's thread")
        .expect("request A is answered");
    assert_eq!(
        held.status, 200,
        "A is answered by its own view: {}",
        held.body
    );

    boot.wait_until("serve the second save from the replacement", |boot| {
        serves(boot, "/second/after")
    });
    let reloads = boot.events_named("dev.reload");
    assert_eq!(
        reloads.len(),
        2,
        "the second save is exactly one more cycle:\n{}",
        boot.text()
    );
    assert!(
        reloads[1].to_string().contains("Blastfile"),
        "the second cycle names the Blastfile: {}",
        reloads[1]
    );
    assert!(
        serves(&boot, "/first/after"),
        "the first save's route still answers:\n{}",
        boot.text()
    );
    assert!(
        boot.child.try_wait().expect("the boot's state").is_none(),
        "the boot exited after the reloads:\n{}",
        boot.text()
    );
}

/// `text` padded with comment lines to at least `bytes` bytes: a valid
/// Blastfile of any size the reader accepts.
fn padded(bytes: usize, text: &str) -> String {
    let line = "# padding: a comment the replacement must carry whole, not truncate\n";
    let mut padded = String::with_capacity(bytes + text.len());
    while padded.len() < bytes {
        padded.push_str(line);
    }
    padded.push_str(text);
    padded
}

/// A valid Blastfile of about 100 KiB, saved during a drain, is applied by the
/// replacement whole: the handoff carries the complete text, not a prefix.
/// A handoff capped at a pipe's 64 KiB refused this save, and the dev tree kept
/// the old topology (bug #467).
#[test]
fn a_large_valid_blastfile_saved_during_the_drain_is_applied_by_the_replacement() {
    let project = Project::new("reload-large-save");
    let (mut boot, release, holder) = boot_with_a_held_view(&project);

    std::fs::write(project.path("Blastfile"), manifest_with(&["first"])).expect("the first save");
    boot.wait_event_mentioning("dev.reload", "Blastfile");

    let large = padded(100 * 1024, &manifest_with(&["first", "second"]));
    assert!(
        large.len() > 64 * 1024,
        "the save is over the old 64 KiB handoff: {} bytes",
        large.len()
    );
    std::fs::write(project.path("Blastfile"), &large).expect("the large save");

    std::fs::write(&release, b"released\n").expect("the release");
    let held = holder
        .join()
        .expect("request A's thread")
        .expect("request A is answered");
    assert_eq!(
        held.status, 200,
        "A is answered by its own view: {}",
        held.body
    );

    boot.wait_until("serve the large save from the replacement", |boot| {
        serves(boot, "/second/after")
    });
    assert_eq!(
        boot.events_named("dev.reload").len(),
        2,
        "the large save is exactly one more cycle:\n{}",
        boot.text()
    );
    assert!(
        boot.child.try_wait().expect("the boot's state").is_none(),
        "the boot exited after the large save:\n{}",
        boot.text()
    );
}
