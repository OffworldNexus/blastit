//! A request that arrives while a `blastit dev` reload is under way is held and
//! answered by the replacement image: never refused, never a `503`, and no
//! `could not be started` warning for it (bug #545, owner decision #548, option A).
//!
//! One `blastit dev` boot of a two-route Python WSGI app. `/app/block` holds the
//! app's worker until the test releases it, so the reload's drain waits for it.
//! From before the save until the replacement serves, clients keep asking
//! `GET /app/during`. From the reload's `Reload` until the exec the scheduler
//! refuses every `SPAWN` (`reloading`), so those requests queue; the old
//! scheduler then answers the still-queued ones `503`. Every such request must be
//! answered `200` by the old image or the replacement within [`ANSWER_BOUND`],
//! and the boot must print no `could not be started` line. Every wait is a
//! deadline on an observable event or file.

#![allow(clippy::unwrap_used, clippy::expect_used)]
#![cfg(feature = "python")]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[path = "common/exec.rs"]
#[allow(dead_code)]
mod exec;

#[path = "common/ports.rs"]
mod ports;

#[path = "common/project.rs"]
mod project;

/// The boot facade every `blastit dev` launch goes through (`common/boot.rs`).
#[path = "common/boot.rs"]
#[expect(dead_code, reason = "this suite uses a subset of the boot facade")]
mod boot;

/// The wire reader: one request, and its parsed answer (`common/views.rs`).
#[path = "common/views.rs"]
#[expect(
    dead_code,
    reason = "this suite uses the request and the answer of the views reader"
)]
mod views;

use boot::{BootCommand, Running};
use ports::{boot_on_ports, free_port, lost_the_port};
use project::Project;
use views::Response;

/// The binary cargo built for this suite.
const BINARY: &str = env!("CARGO_BIN_EXE_blastit");

/// How long a boot, a wait or the replacement may take.
const BOOT_TIMEOUT: Duration = Duration::from_secs(30);

/// How long any request held across the reload may take to be answered. Far
/// below the client's own read timeout, which is what a refused request ends in.
const ANSWER_BOUND: Duration = Duration::from_secs(10);

/// How many clients keep asking across the reload.
const CLIENTS: usize = 4;

/// Pause between two requests of one client. Pacing only: no assertion rests on it.
const PACE: Duration = Duration::from_millis(10);

/// How often a wait looks at its condition again.
const POLL: Duration = Duration::from_millis(25);

/// The import time of `models`, in seconds: the replacement's own load is a real
/// wait that a held request has to cross.
const LOAD_SECONDS: u32 = 1;

/// The words the spawn refusal's warning carries (`spawn_failed`).
const NOT_STARTED: &str = "the view process could not be started";

/// The two routes: `app` is the route under test, `other` gives the scheduler an
/// idle worker that the reload retires.
const MANIFEST: &str = "\
app \"app\"
entrypoint python \"app:app\" {
    preload \"models\"
}

view app GET \"/app/*\" {}

view other GET \"/other/*\" {}
";

/// The app. `/app/block` announces itself in `entered` and waits for `release`;
/// every other request answers with the version `models` holds.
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

/// The `models` module at `version`: its import takes [`LOAD_SECONDS`].
fn models_source(version: u32) -> String {
    format!("import time\n\ntime.sleep({LOAD_SECONDS})\nVERSION = {version}\n")
}

/// `target/py-sapi`, where `make py-sapi` writes the per-minor CPython shims.
fn python_shim_dir() -> Option<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/py-sapi");
    dir.is_dir().then_some(dir)
}

/// The `blastit dev` command of every launch: the loader variables the embedded
/// CPython needs, and the log format the events are read from.
fn dev_boot(dir: &Path, port: u16) -> BootCommand {
    let mut boot = BootCommand::new(BINARY)
        .dir(dir)
        .args(&["dev", "--port", &port.to_string()])
        .inherit(&["LD_LIBRARY_PATH", "HOME", "TMPDIR", "PATH"])
        .env("BLASTIT_MEM_HIGH_WATERMARK", "100")
        .env("BLASTIT_LOG_FORMAT", "json");
    if let Some(shim) = python_shim_dir() {
        boot = boot.env("BLASTIT_PY_SHIM_DIR", shim);
    }
    boot
}

/// Whether `port` answers `GET path` with a `200`.
fn serves(port: u16, path: &str) -> bool {
    views::request(port, "GET", path).is_some_and(|answer| answer.status == 200)
}

/// Waits until the boot serves `/other/warm`, or exits, or [`BOOT_TIMEOUT`]
/// passes. `Err` is the reason, for the launch to name.
fn await_serving(running: &mut Running) -> Result<(), String> {
    let deadline = Instant::now() + BOOT_TIMEOUT;
    loop {
        if serves(running.port, "/other/warm") {
            return Ok(());
        }
        if let Ok(Some(status)) = running.child.try_wait() {
            running.drain_readers();
            return Err(format!("the boot exited ({status}) before it served"));
        }
        if Instant::now() >= deadline {
            return Err(format!("the boot did not serve within {BOOT_TIMEOUT:?}"));
        }
        thread::sleep(POLL);
    }
}

/// Starts `blastit dev` on `dir` and waits until it serves. A launch that lost its
/// port to another process is retried on a fresh one (`ports.rs`).
fn launch(dir: &Path) -> Running {
    let started = boot_on_ports(
        free_port,
        |port| {
            let mut running = dev_boot(dir, port).spawn(port);
            match await_serving(&mut running) {
                Ok(()) => Ok(running),
                Err(why) => Err(format!("{why}:\n{}", running.transcript())),
            }
        },
        |started| matches!(started, Err(text) if lost_the_port(text)),
    );
    started.unwrap_or_else(|text| panic!("`blastit dev` did not start serving:\n{text}"))
}

/// Polls `holds` until it is true, or panics with the boot's transcript once
/// [`BOOT_TIMEOUT`] passes.
fn wait_until(boot: &Running, what: &str, holds: impl Fn(&Running) -> bool) {
    let deadline = Instant::now() + BOOT_TIMEOUT;
    while !holds(boot) {
        assert!(
            Instant::now() < deadline,
            "{what} did not happen within {BOOT_TIMEOUT:?}:\n{}",
            boot.transcript()
        );
        thread::sleep(POLL);
    }
}

/// One request sent across the reload: when it was sent, how long its answer took,
/// and the answer (`None`: nothing came back within the client's read timeout).
struct Probe {
    sent: Duration,
    took: Duration,
    answer: Option<Response>,
}

/// Whether a reload may owe this answer: `200` from the old image (`reload:1`) or
/// from the replacement (`reload:2`). A `503`, a refusal or no answer is not.
fn is_owed(answer: Option<&Response>) -> bool {
    answer.is_some_and(|answer| {
        answer.status == 200
            && (answer.body.contains("reload:1") || answer.body.contains("reload:2"))
    })
}

/// Asks `GET /app/during` until the replacement serves it, recording every answer.
/// It stops at the first answer a reload may not owe, so the failure names that
/// request.
fn hammer(port: u16, origin: Instant, served: &AtomicBool, deadline: Instant) -> Vec<Probe> {
    let mut probes = Vec::new();
    while !served.load(Ordering::Acquire) && Instant::now() < deadline {
        let sent = Instant::now();
        let answer = views::request(port, "GET", "/app/during");
        let took = sent.elapsed();
        if answer
            .as_ref()
            .is_some_and(|answer| answer.status == 200 && answer.body.contains("reload:2"))
        {
            served.store(true, Ordering::Release);
        }
        let owed = is_owed(answer.as_ref());
        probes.push(Probe {
            sent: sent.duration_since(origin),
            took,
            answer,
        });
        if !owed {
            break;
        }
        thread::sleep(PACE);
    }
    probes
}

/// One line per request a reload may not owe: when it was sent, what came back
/// (the status line), and after how long.
fn timeline(probes: &[Probe]) -> String {
    let lines: Vec<String> = probes
        .iter()
        .filter(|probe| !is_owed(probe.answer.as_ref()))
        .map(|probe| {
            let outcome = match &probe.answer {
                Some(answer) => answer.head.lines().next().unwrap_or("").to_string(),
                None => "no answer".to_string(),
            };
            format!("  sent +{:?}: {outcome} after {:?}", probe.sent, probe.took)
        })
        .collect();
    format!(
        "{} requests sent across the reload, {} not answered `200` by the old or the new image:\n{}",
        probes.len(),
        lines.len(),
        lines.join("\n")
    )
}

/// A request held across a reload is answered by the replacement, not refused
/// with `503` and not warned about as a spawn failure (bug #545).
#[test]
fn a_request_held_across_a_reload_is_answered_by_the_replacement() {
    let project = Project::new("reload-gap");
    let entered = project.path("entered");
    let release = project.path("release");
    project.write("Blastfile", MANIFEST);
    project.write("app.py", app_source(&entered, &release));
    project.write("models.py", models_source(1));
    let mut boot = launch(&project.dir);
    let port = boot.port;
    assert_eq!(
        views::request(port, "GET", "/other/warm").map(|answer| answer.status),
        Some(200),
        "the warm-up of `other` answers:\n{}",
        boot.transcript()
    );

    // A holds the app's worker in the app until the test releases it, so the
    // reload's drain has a view to wait for.
    let holder: JoinHandle<Option<Response>> =
        thread::spawn(move || views::request(port, "GET", "/app/block"));
    wait_until(&boot, "the blocking request entered the app", |_| {
        entered.exists()
    });

    // The clients ask from before the save until the replacement serves.
    let origin = Instant::now();
    let deadline = origin + BOOT_TIMEOUT;
    let served = Arc::new(AtomicBool::new(false));
    let clients: Vec<JoinHandle<Vec<Probe>>> = (0..CLIENTS)
        .map(|_| {
            let served = Arc::clone(&served);
            thread::spawn(move || hammer(port, origin, &served, deadline))
        })
        .collect();

    // The save: a valid change of the preloaded module starts the reload.
    std::fs::write(project.path("models.py"), models_source(2)).expect("the changed module");
    wait_until(&boot, "the reload started", |boot| {
        boot.events("dev.reload")
            .iter()
            .any(|event| event.to_string().contains("models.py"))
    });

    // The reload's drain now waits for A. Releasing A ends the drain: the scheduler
    // is stopped with the clients' requests still queued.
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

    let probes: Vec<Probe> = clients
        .into_iter()
        .flat_map(|client| client.join().expect("a client thread"))
        .collect();

    // (a) every request is answered `200` by the old image or the replacement.
    assert!(
        probes.iter().all(|probe| is_owed(probe.answer.as_ref())),
        "a request held across the reload was not answered by the old or new image:\n{}\n{}",
        timeline(&probes),
        boot.transcript()
    );
    for probe in &probes {
        assert!(
            probe.took <= ANSWER_BOUND,
            "a request sent at +{:?} was answered after {:?}, past {ANSWER_BOUND:?} (the client's \
             read timeout is {:?}):\n{}",
            probe.sent,
            probe.took,
            views::REQUEST_TIMEOUT,
            boot.transcript()
        );
    }
    assert!(
        served.load(Ordering::Acquire),
        "the replacement never served /app/during within {BOOT_TIMEOUT:?}:\n{}\n{}",
        timeline(&probes),
        boot.transcript()
    );

    // (b) the reload's own wait is never reported as a failed spawn.
    let transcript = boot.transcript();
    assert!(
        !transcript.contains(NOT_STARTED),
        "a request held by the reload was reported as `{NOT_STARTED}`:\n{transcript}"
    );
    assert!(
        boot.child.try_wait().expect("the boot's state").is_none(),
        "the boot exited after the reload:\n{transcript}"
    );
}
