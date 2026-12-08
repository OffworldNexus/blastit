#![allow(clippy::unwrap_used, clippy::expect_used)]
#![cfg(any(feature = "node", feature = "python"))]
//! How a planned reload ends its views (bug #649).
//!
//! A save that reloads the views retires each one: the scheduler emits
//! `process.retired` with reason `reload`, and the supervisor's `RETIRE` kills the
//! view with `SIGKILL` unless it has already left. The reap then logs
//! `process.exited` as a WARN with `signal: 9`, which reads as a crash. A planned
//! reload's exit is neither: it is not a WARN, and it is not a `SIGKILL`.
//!
//! A (Node): a request the old view holds for 1.5 s is in flight when a working
//! save lands. The request is answered by its own view, and the old view's
//! `process.exited` is not a WARN and has no `signal: 9`.
//!
//! B (Python, raw WSGI): a broken top-level save, its one refusal, then the fix
//! save. No `manifest.warning` says `RETIRE for pid` for a view that had already
//! exited. The race is intermittent, so the scenario runs [`ATTEMPTS`] boots, and
//! the test names how many of them printed the warning.
//!
//! C (Node, negative control): a view that kills itself with `SIGKILL`, which no retire
//! asked for, is still a WARN `process.exited` with `signal: 9` and no `reason`. The planned
//! exit of A never hides a real crash.

#[cfg(feature = "node")]
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::thread::sleep;
use std::time::{Duration, Instant};

#[cfg(feature = "node")]
use serde_json::Value;

/// The HTTP client every request goes through.
#[path = "common/views.rs"]
#[allow(dead_code)]
mod views;

/// The loopback ports every boot takes.
#[path = "common/ports.rs"]
#[allow(dead_code)]
mod ports;

/// The Node boots and project copies.
#[cfg(feature = "node")]
#[path = "common/node_boot.rs"]
mod node_boot;
#[cfg(feature = "node")]
use node_boot::{Boot, node_env, nodes_under_test, remove_tree, write_project};

/// The child-process helpers `boot.rs` drives.
#[cfg(feature = "python")]
#[path = "common/exec.rs"]
#[allow(dead_code)]
mod exec;

/// The boot facade every `blastit dev` launch of the Python case goes through.
#[cfg(feature = "python")]
#[path = "common/boot.rs"]
#[allow(dead_code)]
mod boot;
#[cfg(feature = "python")]
use boot::lab::Forwarded;
#[cfg(feature = "python")]
use boot::{BootCommand, Running};

/// A temporary project root for the Python case.
#[cfg(feature = "python")]
#[path = "common/project.rs"]
mod project;
#[cfg(feature = "python")]
use ports::{boot_on_free_port, lost_the_port};
#[cfg(feature = "python")]
use project::Project;

/// The binary cargo built for this suite.
#[cfg(feature = "python")]
const BINARY: &str = env!("CARGO_BIN_EXE_blastit");

/// The body a working app answers with, and the body a fix save puts in its place.
#[cfg(feature = "node")]
const OLD: &str = "old-body-v1";
#[cfg(feature = "node")]
const NEW: &str = "new-body-v2";

/// How long a reload, a body or a file may take to appear.
const WAIT: Duration = Duration::from_secs(60);

/// How often a wait looks again.
const POLL: Duration = Duration::from_millis(25);

/// How long a reload cycle runs after its refusal or its fix before the events are
/// read: the negative check cannot wait on a warning that must not come.
#[cfg(feature = "python")]
const SETTLE: Duration = Duration::from_secs(2);

/// How many broken-then-fixed boots the Python case runs, since the race it pins is
/// intermittent.
#[cfg(feature = "python")]
const ATTEMPTS: usize = 5;

/// The refusal's last clause: the one sentence a refused save prints (`load_probe.rs`,
/// `REFUSAL_ENDING`, #643).
#[cfg(feature = "python")]
const REFUSAL_ENDING: &str = "requests answer an error page until a save that loads";

/// Serialises the boots of this file: each case reads its own boot's events, and a
/// second boot running beside it only slows them. A poisoned lock is still a lock.
fn serial() -> MutexGuard<'static, ()> {
    static SERIAL: Mutex<()> = Mutex::new(());
    SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Whether `event` is about process `pid`.
#[cfg(feature = "node")]
fn is_pid(event: &Value, pid: u32) -> bool {
    event["pid"].as_u64() == Some(u64::from(pid))
}

/// Whether the boot retired process `pid` for a reload.
#[cfg(feature = "node")]
fn retired_for_reload(events: &[Value], pid: u32) -> bool {
    events.iter().any(|event| {
        event["event"] == "process.retired" && is_pid(event, pid) && event["reason"] == "reload"
    })
}

/// The `process.exited` event of process `pid`, once the boot has reaped it.
#[cfg(feature = "node")]
fn exit_of(events: &[Value], pid: u32) -> Option<Value> {
    events
        .iter()
        .find(|event| event["event"] == "process.exited" && is_pid(event, pid))
        .cloned()
}

/// Every JSON event the Node boot has written on stdout so far.
#[cfg(feature = "node")]
fn events_of(boot: &Boot) -> Vec<Value> {
    let text = fs::read_to_string(boot.dir.join("stdout.txt")).unwrap_or_default();
    text.lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// Polls the boot's events until `check` holds, for at most [`WAIT`]. A miss panics
/// with the boot's log, so the failure names what the boot said.
#[cfg(feature = "node")]
fn await_events(boot: &Boot, what: &str, check: impl Fn(&[Value]) -> bool) {
    let deadline = Instant::now() + WAIT;
    while !check(&events_of(boot)) {
        assert!(
            Instant::now() < deadline,
            "{what} within {WAIT:?}:\n{}",
            boot.log()
        );
        sleep(POLL);
    }
}

/// Polls `GET /ok` until it answers `200` with `body`, for at most [`WAIT`].
#[cfg(feature = "node")]
fn await_body(boot: &Boot, body: &str) {
    let deadline = Instant::now() + WAIT;
    loop {
        if views::request(boot.port, "GET", "/ok")
            .is_some_and(|reply| reply.status == 200 && reply.body == body)
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "GET /ok never answered 200 with {body:?} within {WAIT:?}:\n{}",
            boot.log()
        );
        sleep(POLL);
    }
}

/// The pid of the view, which the working entry reports on `GET /pid`.
#[cfg(feature = "node")]
fn pid_of(boot: &Boot) -> u32 {
    let reply = boot.get("/pid");
    reply.body.trim().parse().unwrap_or_else(|err| {
        panic!(
            "GET /pid is not a pid ({err}): {:?}\n{}",
            reply.body,
            boot.log()
        )
    })
}

/// Waits until `path` exists, or fails after [`WAIT`].
#[cfg(feature = "node")]
fn wait_for_file(path: &Path) {
    let deadline = Instant::now() + WAIT;
    while !path.exists() {
        assert!(
            Instant::now() < deadline,
            "`{}` never appeared",
            path.display()
        );
        sleep(POLL);
    }
}

/// The Blastfile of the Node case: one view, the entry it serves.
#[cfg(feature = "node")]
const NODE_BLASTFILE: &str =
    "app \"reload-exit\"\nentrypoint node \"server.mjs\"\n\nview site \"/*\" {}\n";

/// The entry file the Node case saves.
#[cfg(feature = "node")]
const NODE_ENTRY_FILE: &str = "server.mjs";

/// The Node entry: `/pid` names the view, `/slow` marks `ENTERED` and holds its
/// request for 1.5 s, and every other path answers `BODY`.
#[cfg(feature = "node")]
const NODE_SLOW_ENTRY: &str = r#"import { writeFileSync } from 'node:fs';

const ENTERED = 'ENTERED_PATH';

export default {
  fetch: async (req) => {
    const path = new URL(req.url, 'http://fixture.invalid').pathname;
    if (path === '/pid') {
      return new Response(String(process.pid));
    }
    if (path === '/slow') {
      writeFileSync(ENTERED, 'entered');
      await new Promise((resolve) => setTimeout(resolve, 1500));
      return new Response('SLOW', { headers: { 'content-type': 'text/plain' } });
    }
    return new Response('BODY', { headers: { 'content-type': 'text/plain' } });
  },
};
"#;

/// The slow Node entry answering `body`, with `entered` as its marker file.
#[cfg(feature = "node")]
fn node_slow_entry(body: &str, entered: &Path) -> String {
    NODE_SLOW_ENTRY
        .replace("ENTERED_PATH", &entered.display().to_string())
        .replace("BODY", body)
}

/// Where this suite keeps its Node projects and marker files, under the run's target
/// temp directory.
#[cfg(feature = "node")]
fn node_scratch_root() -> PathBuf {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("reload-exit-kind");
    blastit_testkit::fs::create_dirs(&root).expect("the scratch root");
    root
}

/// A save that reloads the Node views while a request is held by the old view
/// (bug #649): the held request is answered by its own view, the old view is retired
/// for the reload, and its exit is a planned one, neither a WARN nor a `SIGKILL`.
#[cfg(feature = "node")]
#[test]
fn a_node_save_retires_the_old_view_as_a_planned_reload() {
    let _serial = serial();
    for node in nodes_under_test() {
        let tag = format!("node-reload-exit-{}", node.version);
        let dir = node_scratch_root().join(&tag);
        let entered = node_scratch_root().join(format!("{tag}.entered"));
        remove_tree(&dir);
        let _ = fs::remove_file(&entered);
        write_project(
            &dir,
            NODE_BLASTFILE,
            &[(NODE_ENTRY_FILE, node_slow_entry(OLD, &entered).as_str())],
        );
        let env = node_env(&node.path, &[]);
        let boot = Boot::start_with(&dir, &tag, &env, &[], "/ok");
        await_body(&boot, OLD);
        let old_pid = pid_of(&boot);

        // The request the old view holds: it is in flight once the view has marked it.
        let port = boot.port;
        let holder = std::thread::spawn(move || views::try_request(port, "GET", "/slow"));
        wait_for_file(&entered);

        // The working save lands while the request is still in flight.
        fs::write(dir.join(NODE_ENTRY_FILE), node_slow_entry(NEW, &entered))
            .expect("the working save");

        let held = holder
            .join()
            .expect("the held request's thread")
            .unwrap_or_else(|err| panic!("the held request got no answer: {err}\n{}", boot.log()));
        assert_eq!(
            (held.status, held.body.as_str()),
            (200, "SLOW"),
            "the held request is answered by its own view:\n{}",
            boot.log()
        );

        await_events(&boot, "the old view is retired for the reload", |events| {
            retired_for_reload(events, old_pid)
        });
        await_events(&boot, "the old view's exit is reported", |events| {
            exit_of(events, old_pid).is_some()
        });

        let events = events_of(&boot);
        let exit = exit_of(&events, old_pid).expect("the old view's exit");
        assert!(
            exit["level"] != "warn",
            "a view retired for a planned reload is logged as a WARN `process.exited`: {exit}\n{}",
            boot.log()
        );
        assert!(
            exit["signal"] != 9,
            "a view retired for a planned reload was SIGKILLed by the supervisor: {exit}\n{}",
            boot.log()
        );
        assert!(
            exit["reason"] == "reload",
            "the old view's planned exit names the reload that retired it: {exit}\n{}",
            boot.log()
        );
    }
}

/// The lines of the Python app: `answering` is a raw WSGI application answering `body`.
#[cfg(feature = "python")]
fn answering(body: &str) -> String {
    format!(
        "def application(environ, start_response):\n    \
         start_response('200 OK', [('Content-Type', 'text/plain')])\n    \
         return [b'{body}']\n"
    )
}

/// The Blastfile of the Python case: one view on every path.
#[cfg(feature = "python")]
const MANIFEST: &str = "app \"app\"\nentrypoint python \"app:application\"\n\n\
                        view app regex '.*' {\n}\n";

/// `target/py-sapi`, where `make py-sapi` writes the per-minor CPython shims.
#[cfg(feature = "python")]
fn python_shim_dir() -> Option<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/py-sapi");
    dir.is_dir().then_some(dir)
}

/// The `blastit dev` command of the Python case: reload on, JSON events on stdout, an
/// empty environment and the loader variables the embedded CPython needs.
#[cfg(feature = "python")]
fn dev_boot(dir: &Path, port: u16) -> BootCommand {
    let mut boot = BootCommand::new(BINARY)
        .dir(dir)
        .args(&["dev", "--port", &port.to_string()])
        .inherit(&["LD_LIBRARY_PATH", "HOME", "TMPDIR", "PATH"])
        .budgets(Forwarded::from_process_or_lab_default())
        .env("BLASTIT_MEM_HIGH_WATERMARK", "100")
        .env("BLASTIT_LOG_FORMAT", "json");
    if let Some(shim) = python_shim_dir() {
        boot = boot.env("BLASTIT_PY_SHIM_DIR", shim);
    }
    boot
}

/// Everything a running boot wrote, on either stream.
#[cfg(feature = "python")]
fn text(running: &Running) -> String {
    format!("{}{}", running.stdout_text(), running.stderr_text())
}

/// Waits until the boot answers `/` with `body`.
#[cfg(feature = "python")]
fn answers(running: &mut Running, body: &str) {
    let reply = running
        .wait_answer("/", WAIT, |reply| reply.status == 200 && reply.body == body)
        .unwrap_or_else(|err| panic!("the boot never answered `{body}`: {err}"));
    assert_eq!(reply.body, body);
}

/// Waits until the boot answers `/` with the refusal page (`500`), which names `named`
/// (#643).
#[cfg(feature = "python")]
fn answers_refusal_page(running: &mut Running, named: &str) {
    let reply = running
        .wait_answer("/", WAIT, |reply| reply.status == 500)
        .unwrap_or_else(|err| panic!("the boot never answered the refusal page: {err}"));
    assert!(
        reply.body.contains(named),
        "the refusal page does not name `{named}`:\n{}",
        reply.body
    );
}

/// Waits until the boot's output contains `needle`, and fails if the boot exits first.
#[cfg(feature = "python")]
fn output_names(running: &mut Running, needle: &str) {
    let deadline = Instant::now() + WAIT;
    while !text(running).contains(needle) {
        assert!(
            running
                .child
                .try_wait()
                .expect("the boot's state")
                .is_none(),
            "the boot exited before it named `{needle}`:\n{}",
            text(running)
        );
        assert!(
            Instant::now() < deadline,
            "the boot never named `{needle}`:\n{}",
            text(running)
        );
        sleep(POLL);
    }
}

/// The message of every `manifest.warning` that says `RETIRE for pid`: the supervisor
/// refusing a `RETIRE` for a view that had already exited.
#[cfg(feature = "python")]
fn retire_warnings(running: &Running) -> Vec<String> {
    let events = running.events("manifest.warning");
    events
        .iter()
        .filter_map(|event| event["message"].as_str())
        .filter(|message| message.contains("RETIRE for pid"))
        .map(str::to_owned)
        .collect()
}

/// A broken top-level save, its refusal, and the fix, on a boot of its own: no
/// `RETIRE for pid` warning may come from the reloads these saves start (bug #649).
/// Run [`ATTEMPTS`] times, and the failure counts the boots that printed one.
#[cfg(feature = "python")]
#[test]
fn a_python_reload_after_a_broken_save_never_retires_a_view_that_already_exited() {
    let _serial = serial();
    let mut found = Vec::new();
    for attempt in 1..=ATTEMPTS {
        let project = Project::new(&format!("reload-retire-{attempt}"));
        project.write("Blastfile", MANIFEST);
        project.write("app.py", answering("old"));
        let mut running = boot_on_free_port(
            |port| dev_boot(&project.dir, port).spawn(port),
            |running| lost_the_port(&text(running)),
        );
        answers(&mut running, "old");

        project.write("app.py", "raise RuntimeError(\"boom\")\n");
        output_names(&mut running, REFUSAL_ENDING);
        answers_refusal_page(&mut running, "boom");

        project.write("app.py", answering("new"));
        answers(&mut running, "new");
        sleep(SETTLE);

        let retires = retire_warnings(&running);
        if !retires.is_empty() {
            found.push(format!(
                "boot {attempt}: {}\n{}",
                retires.join(" | "),
                text(&running)
            ));
        }
        running.terminate();
    }
    assert!(
        found.is_empty(),
        "{} of {ATTEMPTS} boots warned `RETIRE for pid` for a view that had already exited:\n{}",
        found.len(),
        found.join("\n---\n")
    );
}

/// The Node entry of the crash case: `/pid` names the view, `/crash` kills the view with
/// `SIGKILL` from inside, and every other path answers `alive`.
#[cfg(feature = "node")]
const NODE_CRASH_ENTRY: &str = r#"export default {
  fetch: async (req) => {
    const path = new URL(req.url, 'http://fixture.invalid').pathname;
    if (path === '/pid') {
      return new Response(String(process.pid));
    }
    if (path === '/crash') {
      process.kill(process.pid, 'SIGKILL');
    }
    return new Response('alive', { headers: { 'content-type': 'text/plain' } });
  },
};
"#;

/// A view that kills itself, and that no retire asked for, is a crash (#649's negative
/// control): its `process.exited` is a WARN with `signal` `9`, and it names no retire reason.
#[cfg(feature = "node")]
#[test]
fn a_view_that_kills_itself_is_still_a_warned_crash() {
    let _serial = serial();
    for node in nodes_under_test() {
        let tag = format!("node-crash-exit-{}", node.version);
        let dir = node_scratch_root().join(&tag);
        remove_tree(&dir);
        write_project(&dir, NODE_BLASTFILE, &[(NODE_ENTRY_FILE, NODE_CRASH_ENTRY)]);
        let env = node_env(&node.path, &[]);
        let boot = Boot::start_with(&dir, &tag, &env, &[], "/ok");
        await_body(&boot, "alive");
        let crashed_pid = pid_of(&boot);

        // The view dies inside this request: its answer is the scheduler's, and not asserted.
        let _ = views::try_request(boot.port, "GET", "/crash");
        await_events(&boot, "the killed view's exit is reported", |events| {
            exit_of(events, crashed_pid).is_some()
        });

        let events = events_of(&boot);
        let exit = exit_of(&events, crashed_pid).expect("the killed view's exit");
        assert!(
            exit["level"] == "warn" && exit["signal"] == 9,
            "a view that killed itself is a WARN `process.exited` with signal 9: {exit}\n{}",
            boot.log()
        );
        assert!(
            exit["reason"].is_null(),
            "a view init never retired names no retire reason: {exit}\n{}",
            boot.log()
        );
    }
}
