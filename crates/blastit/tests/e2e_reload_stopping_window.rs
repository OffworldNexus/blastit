//! A save that lands in the stopping window of a reload is load-checked, and a
//! broken app never ends `blastit dev` (bug #544).
//!
//! A reload cycle drains the views, sets its stage to `Stopping` and re-execs
//! stage 1 in the same pid. A save that lands after the drain's last probe and
//! before that `execve` is only deferred, so nothing checks it before the
//! replacement imports the app from disk. A broken app then exits the replacement
//! with status 1, and that ends `blastit dev`. An app edit must never end a dev
//! session.
//!
//! The window is held with ptrace (`common/exec_stop.rs`), never a sleep. The boot
//! is traced from its own first `execve`, and a good save starts the reload. At
//! the replacement's `execve` (its image mapped, nothing run yet) the test writes the
//! broken file, then releases the boot.
//!
//! What the hold stops, exactly: at `PTRACE_EVENT_EXEC` the old image is already
//! gone, with its `Stopping` state and its drain-end probe. The write lands after
//! that drain-end check and before the replacement runs anything, so the replacement
//! is the first thing to import the broken file, and nothing had checked it.
//!
//! Three cases. The app itself breaks (`app.py`). A module the app imports raises
//! when imported, or has a syntax error (`helpers.py`): the failure names it, and a
//! save of that module alone must reach the same replacement.
//!
//! The expected behaviour, once the replacement answers:
//!
//! - the boot is still running, under the same pid, and keeps running;
//! - the listener answers exactly `500`, with a body that names the failure
//!   (`SyntaxError`, `app.py`; or the module), not a refused or hung connection;
//! - the secret marker is in no answer body, on any request while the app is broken;
//! - the next good save is applied and served by that same pid, as one re-exec.
//!
//! Every wait is a deadline on an observable event: an answer, or the boot's exit.

#![allow(clippy::unwrap_used, clippy::expect_used)]
#![cfg(feature = "python")]

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, sleep};
use std::time::{Duration, Instant};

#[path = "common/boot.rs"]
#[allow(dead_code)]
mod boot;

#[path = "common/exec.rs"]
#[allow(dead_code)]
mod exec;

#[path = "common/exec_stop.rs"]
#[allow(dead_code)]
mod exec_stop;

#[path = "common/ports.rs"]
#[allow(dead_code)]
mod ports;

#[path = "common/project.rs"]
#[allow(dead_code)]
mod project;

#[path = "common/views.rs"]
#[allow(dead_code)]
mod views;

use boot::{BootCommand, Running};
use ports::{boot_on_free_port, lost_the_port};
use project::Project;

/// The binary cargo built for this suite.
const BINARY: &str = env!("CARGO_BIN_EXE_blastit");

/// How long the boot may take to serve, and how long the replacement may take to
/// answer or exit.
const BOOT_TIMEOUT: Duration = Duration::from_secs(30);

/// The ceiling on the boot, its first save and the reload's `execve`. The hold ends
/// at that `execve`, not at this bound.
const HOLD_BOUND: Duration = Duration::from_secs(90);

/// How often a wait looks again.
const POLL: Duration = Duration::from_millis(25);

/// The secret the broken app carries. No answer body may ever contain it.
const MARKER: &str = "stopping-window-secret-544";

/// The Blastfile: one view on every path.
const MANIFEST: &str =
    "app \"app\"\nentrypoint python \"app:application\"\n\nview app regex '.*' {\n}\n";

/// The JSON event name of a refusal warning, and of a reload, as the boot prints them.
const WARNING: &str = "\"event\":\"manifest.warning\"";
const RELOAD: &str = "\"event\":\"dev.reload\"";

/// A WSGI application answering `body`.
fn answering(body: &str) -> String {
    format!(
        "def application(environ, start_response):\n    \
         start_response('200 OK', [('Content-Type', 'text/plain')])\n    \
         return [b'{body}']\n"
    )
}

/// The app a broken save writes: the secret in a string, then a syntax error on the
/// `def` line, so the import of the replacement refuses it.
fn broken() -> String {
    format!("SECRET = \"{MARKER}\"\n\ndef application(environ, start_response\n    return [b'x']\n")
}

/// A WSGI application that imports `helpers` and answers its `BODY`. `note` changes its
/// bytes, so a save of it is a write of different content.
fn importing_helpers(note: &str) -> String {
    format!(
        "import helpers\n\ndef application(environ, start_response):\n    \
         start_response('200 OK', [('Content-Type', 'text/plain')])\n    \
         return [helpers.BODY.encode()]\n# {note}\n"
    )
}

/// `target/py-sapi`, where `make py-sapi` writes the per-minor CPython shims.
fn python_shim_dir() -> Option<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/py-sapi");
    dir.is_dir().then_some(dir)
}

/// The `blastit dev` command of every launch: the loader variables the embedded
/// CPython needs, and the JSON log format.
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

/// Whether `argv` is the replacement a reload re-execs. Only a reload's argv carries
/// `--dev-reload-since`; the boot's own stage-1 `execve` does not.
fn is_reload(argv: &[Vec<u8>]) -> bool {
    argv.iter()
        .any(|token| token.starts_with(b"--dev-reload-since="))
}

/// Polls `GET /warm` until it answers `200`, `done` is set, or [`BOOT_TIMEOUT`]
/// passes. Returns whether the boot served.
fn served(port: u16, done: &AtomicBool) -> bool {
    let deadline = Instant::now() + BOOT_TIMEOUT;
    while !done.load(Ordering::Acquire) && Instant::now() < deadline {
        if views::request(port, "GET", "/warm").is_some_and(|reply| reply.status == 200) {
            return true;
        }
        sleep(POLL);
    }
    false
}

/// Starts `blastit dev` traced from its first `execve`, then holds the replacement
/// that the first good save starts, at its own `execve`. The boot writes `boot_app`,
/// the good save writes `reload_app`, and `hold` runs in the window: the broken write
/// lands there.
///
/// `Err` is the boot's output when the hold did not happen (the boot exited or
/// wedged before its reload), so the caller can retry a lost port.
fn launch_into_broken_reload(
    project: &Project,
    port: u16,
    boot_app: &str,
    reload_app: &str,
    hold: impl FnOnce() -> io::Result<()>,
) -> Result<Running, String> {
    project.write("app.py", boot_app);
    let running = dev_boot(&project.dir, port)
        .configure(exec_stop::traced)
        .try_spawn(port)
        .unwrap_or_else(|err| {
            panic!(
                "spawning `blastit dev` traced to hold its reload needs ptrace of the test's own \
                 child (kernel.yama.ptrace_scope <= 2; at 2 it also needs CAP_SYS_PTRACE): {err}"
            )
        });
    let pid = running.child.id();

    // The good save that starts the reload, once the boot serves. It runs beside the
    // hold: the traced boot is resumed by `at_exec` until the reload's `execve`.
    let done = std::sync::Arc::new(AtomicBool::new(false));
    let saver = {
        let done = std::sync::Arc::clone(&done);
        let app = project.path("app.py");
        let reload_app = reload_app.to_string();
        thread::spawn(move || {
            if served(port, &done) {
                let _ = fs::write(&app, reload_app);
            }
        })
    };

    let held = exec_stop::at_exec(pid, HOLD_BOUND, is_reload, hold);
    done.store(true, Ordering::Release);
    saver.join().expect("the saver thread");
    if held {
        return Ok(running);
    }
    running.drain_readers();
    Err(format!(
        "the reload's replacement was not held at its `execve` within {HOLD_BOUND:?}:\n{}",
        running.transcript()
    ))
}

/// The replacement's first answer to `GET /warm`: the answer, or the boot's exit with its
/// output, or the deadline with the output.
fn first_answer(boot: &mut Running, port: u16) -> views::Response {
    let pid = boot.child.id();
    let deadline = Instant::now() + BOOT_TIMEOUT;
    let mut answer = None;
    while boot.child.try_wait().expect("the boot's state").is_none() && Instant::now() < deadline {
        if let Ok(reply) = views::try_request(port, "GET", "/warm") {
            answer = Some(reply);
            break;
        }
        sleep(POLL);
    }

    if let Some(status) = boot.child.try_wait().expect("the boot's state") {
        boot.drain_readers();
        panic!(
            "`blastit dev` (pid {pid}) exited ({status}) when its replacement imported a file \
             saved in the reload's stopping window; a dev session must survive an app edit:\n{}",
            boot.transcript()
        );
    }
    answer.unwrap_or_else(|| {
        panic!(
            "the replacement (pid {pid}) answered nothing within {BOOT_TIMEOUT:?}:\n{}",
            boot.transcript()
        )
    })
}

/// How many lines of the boot's output (both streams) carry every one of `parts`.
fn lines_with(boot: &Running, parts: &[&str]) -> usize {
    boot.transcript()
        .lines()
        .filter(|line| parts.iter().all(|part| line.contains(part)))
        .count()
}

/// Polls [`lines_with`] until it reaches `at_least`, or the deadline passes, and returns it.
fn wait_for_lines(boot: &Running, parts: &[&str], at_least: usize) -> usize {
    let deadline = Instant::now() + BOOT_TIMEOUT;
    loop {
        let count = lines_with(boot, parts);
        if count >= at_least || Instant::now() >= deadline {
            return count;
        }
        sleep(POLL);
    }
}

/// The boot's output lines that say the boot has no interpreter to compile a save with:
/// the warning a save printed before a probe checked it (#544).
fn interpreter_lines(boot: &Running) -> Vec<String> {
    boot.transcript()
        .lines()
        .filter(|line| line.contains("no interpreter"))
        .map(str::to_string)
        .collect()
}

/// A save that lands in the stopping window of a reload is load-checked before the
/// replacement imports it: the dev session keeps its pid and listener, answers an
/// error (never a secret), warns once, and serves the next good save as one re-exec
/// (bug #544).
#[test]
fn a_save_in_the_reload_stopping_window_is_checked_before_the_replacement_imports_it() {
    let project = Project::new("reload-stopping-window");
    project.write("Blastfile", MANIFEST);
    let app = project.path("app.py");
    let mut boot = boot_on_free_port(
        |port| {
            launch_into_broken_reload(
                &project,
                port,
                &answering("old"),
                &answering("reload"),
                || fs::write(&app, broken()),
            )
        },
        |launched| matches!(launched, Err(text) if lost_the_port(text)),
    )
    .unwrap_or_else(|text| panic!("`blastit dev` never reached its reload's `execve`:\n{text}"));
    let port = boot.port;
    let pid = boot.child.id();

    // The replacement's one refusal is printed once its error state is set, and the first
    // request is made after it, so no request races that state into a view spawn.
    let refused = wait_for_lines(&boot, &[WARNING, "SyntaxError", "app.py"], 1);
    assert_eq!(
        refused,
        1,
        "the broken save must print one manifest.warning naming SyntaxError and app.py:\n{}",
        boot.transcript()
    );

    let reply = first_answer(&mut boot, port);
    assert_eq!(
        reply.status, 500,
        "a request to the replacement that cannot import the app must get the error page:\n{}",
        reply.body
    );
    assert!(
        reply.body.contains("SyntaxError") && reply.body.contains("app.py"),
        "the error page must name the failure (SyntaxError, app.py):\n{}",
        reply.body
    );
    assert!(
        !reply.body.contains(MARKER),
        "the broken app's secret reached an answer body:\n{}",
        reply.body
    );

    // The broken save is refused once, by the replacement's own boot, and no line says
    // the boot has no interpreter to compile with, not even the request's view spawn.
    assert_eq!(
        lines_with(&boot, &[WARNING, "SyntaxError", "app.py"]),
        1,
        "the broken save must print exactly one manifest.warning naming SyntaxError and app.py:\n{}",
        boot.transcript()
    );
    assert!(
        interpreter_lines(&boot).is_empty(),
        "a broken save printed an interpreter warning:\n{}",
        boot.transcript()
    );
    let reloads = wait_for_lines(&boot, &[RELOAD], 1);
    assert_eq!(
        reloads,
        1,
        "the first reload must have printed exactly one dev.reload before the replacement:\n{}",
        boot.transcript()
    );

    // Still broken on the next request: the same error page, the same secret-free body.
    let again = views::try_request(port, "GET", "/warm")
        .unwrap_or_else(|err| panic!("the broken session stopped answering: {err}"));
    assert_eq!(
        again.status, 500,
        "the error page did not persist:\n{}",
        again.body
    );
    assert!(
        !again.body.contains(MARKER),
        "the broken app's secret reached a later answer body:\n{}",
        again.body
    );
    assert!(
        boot.child.try_wait().expect("the boot's state").is_none(),
        "`blastit dev` (pid {pid}) exited while answering the broken app:\n{}",
        boot.transcript()
    );

    // The next good save is applied and served by the same boot, as one more re-exec.
    project.write("app.py", answering("fixed"));
    let fixed = boot
        .wait_answer("/warm", BOOT_TIMEOUT, |reply| {
            reply.status == 200 && reply.body == "fixed"
        })
        .unwrap_or_else(|text| {
            panic!("the next good save was not served within {BOOT_TIMEOUT:?}:\n{text}")
        });
    assert_eq!(fixed.body, "fixed");
    assert_eq!(boot.child.id(), pid, "the dev session changed pid");
    assert!(
        boot.child.try_wait().expect("the boot's state").is_none(),
        "`blastit dev` (pid {pid}) exited after the good save was served:\n{}",
        boot.transcript()
    );
    let after = wait_for_lines(&boot, &[RELOAD], reloads + 1);
    assert_eq!(
        after,
        reloads + 1,
        "the good save must re-exec once: exactly one more dev.reload:\n{}",
        boot.transcript()
    );
    assert!(
        interpreter_lines(&boot).is_empty(),
        "the good save printed an interpreter warning:\n{}",
        boot.transcript()
    );
}

/// A module the app imports that breaks in the stopping window is the failure the
/// replacement names, so a save of that module alone is seen and served by the same boot
/// (#544). Before the fix the app's own file was the only one watched, and the fixing save
/// to `helpers.py` was never seen.
/// The shared body of the module cases: `helpers.py` is broken in the window (`broken`), the
/// replacement's refusal names `failure` and `helpers.py`, and a save of `helpers.py` alone is
/// served by the same pid.
fn a_module_broken_in_the_window_is_named_and_its_fix_is_served(
    tag: &str,
    broken: &str,
    failure: &str,
) {
    let project = Project::new(tag);
    project.write("Blastfile", MANIFEST);
    project.write("helpers.py", "BODY = 'old'\n");
    let helpers = project.path("helpers.py");
    let mut boot = boot_on_free_port(
        |port| {
            launch_into_broken_reload(
                &project,
                port,
                &importing_helpers("boot"),
                &importing_helpers("reload"),
                || fs::write(&helpers, broken),
            )
        },
        |launched| matches!(launched, Err(text) if lost_the_port(text)),
    )
    .unwrap_or_else(|text| panic!("`blastit dev` never reached its reload's `execve`:\n{text}"));
    let port = boot.port;
    let pid = boot.child.id();

    // The refusal is printed once the error state is set; the first request follows it.
    let refused = wait_for_lines(&boot, &[WARNING, failure, "helpers.py"], 1);
    assert_eq!(
        refused,
        1,
        "the broken module must print one manifest.warning naming helpers.py:\n{}",
        boot.transcript()
    );

    let reply = first_answer(&mut boot, port);
    assert_eq!(
        reply.status, 500,
        "a request to the replacement whose import failed must get the error page:\n{}",
        reply.body
    );
    assert!(
        reply.body.contains("helpers.py") && reply.body.contains(failure),
        "the error page must name the failing module (helpers.py) and its failure:\n{}",
        reply.body
    );

    // Only the module is saved: the app file is untouched.
    project.write("helpers.py", "BODY = 'helped'\n");
    let fixed = boot
        .wait_answer("/warm", BOOT_TIMEOUT, |reply| {
            reply.status == 200 && reply.body == "helped"
        })
        .unwrap_or_else(|text| {
            panic!("the fixing save of helpers.py was not served within {BOOT_TIMEOUT:?}:\n{text}")
        });
    assert_eq!(fixed.body, "helped");
    assert_eq!(boot.child.id(), pid, "the dev session changed pid");
    assert!(
        boot.child.try_wait().expect("the boot's state").is_none(),
        "`blastit dev` (pid {pid}) exited after the fixing save was served:\n{}",
        boot.transcript()
    );
}

/// A module the app imports that raises when the window breaks it: the error page names it,
/// and a save of that module alone is served by the same pid (#544).
#[test]
fn a_runtime_error_in_an_imported_module_is_named_and_its_fix_is_served() {
    a_module_broken_in_the_window_is_named_and_its_fix_is_served(
        "stopping-helpers",
        "raise RuntimeError(\"helpers broke\")\n",
        "helpers broke",
    );
}

/// A module the app imports with a syntax error when the window breaks it. The failure's own
/// sentence names `helpers.py`, while the app's frame is the innermost traceback frame, so
/// the named module is read from every group of the sentence (#544).
#[test]
fn a_syntax_error_in_an_imported_module_is_named_and_its_fix_is_served() {
    a_module_broken_in_the_window_is_named_and_its_fix_is_served(
        "stopping-syntax",
        "BODY = (\n",
        "was never closed",
    );
}
