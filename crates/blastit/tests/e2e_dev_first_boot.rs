//! `TESTING_PLAN.md` §4 (`blastit dev`: live reload) and §2 (applications & runtimes), driven
//! through the real binary with reload **on** (the default): a Python app that cannot start on
//! its first boot does not end `blastit dev` (#679). The boot announces `ready`, its port
//! answers the same `500` refusal page a broken save gets (#675) naming the file and the error,
//! the process stays up, and a fix save serves the app again. A fix that creates a module the
//! app never loaded is the same kind of save.
//!
//! Refused at boot with its sentence and a non-zero exit, and never kept: a port another process
//! holds, a `Blastfile` that does not parse, a manifest with no entrypoint, an app's own failure
//! under `--no-reload` (no watcher is there to serve the page), and an import that never finishes
//! (the watchdog ends the process at its limit, and there is no app to serve). A dev server bound
//! beyond loopback answers a plain `500` with no detail.
//!
//! The Node and PHP first boots are in `e2e_dev_first_boot_node.rs` and
//! `e2e_dev_first_boot_php.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used)]
#![cfg(feature = "python")]

use std::path::{Path, PathBuf};

use blastit_testkit::wait;

/// The boot facade every `blastit dev` launch goes through.
#[path = "common/boot.rs"]
#[allow(dead_code)]
mod boot;
#[path = "common/exec.rs"]
#[allow(dead_code)]
mod exec;
#[path = "common/first_boot.rs"]
mod first_boot;
#[path = "common/ports.rs"]
mod ports;
#[path = "common/project.rs"]
mod project;
#[path = "common/views.rs"]
#[allow(dead_code)]
mod views;

use boot::lab::Forwarded;
use boot::{BootCommand, Running};
use first_boot::{assert_html_page, assert_no_detail, assert_page};
use ports::{boot_on_free_port, lost_the_port};
use project::Project;
use views::Response;

/// The binary cargo built for this suite.
const BINARY: &str = env!("CARGO_BIN_EXE_blastit");

/// The one-view project every case boots, served by `app:application`.
const MANIFEST: &str = "app \"app\"\nentrypoint python \"app:application\"\n\n\
                        view app regex '.*' {\n}\n";

/// A syntax error on line 2: a list display left with a stray comma.
const BROKEN_SYNTAX: &str = "def application(environ, start_response):\n    return [b'ok' ,,\n";

/// An app that imports a module nobody has created yet.
const BROKEN_IMPORT: &str = "from blastit_missing_helpers import BODY\n\n\n\
    def application(environ, start_response):\n    \
    start_response('200 OK', [('Content-Type', 'text/plain')])\n    \
    return [BODY.encode()]\n";

/// An app that answers `body`.
fn answering(body: &str) -> String {
    format!(
        "def application(environ, start_response):\n    \
         start_response('200 OK', [('Content-Type', 'text/plain')])\n    \
         return [b'{body}']\n"
    )
}

/// `target/py-sapi`, where `make py-sapi` writes the per-minor CPython shims.
fn python_shim_dir() -> Option<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/py-sapi");
    dir.is_dir().then_some(dir)
}

/// A project whose app is `app`, with the one-view manifest.
fn project(tag: &str, app: &str) -> Project {
    let project = Project::new(tag);
    project.write("Blastfile", MANIFEST);
    project.write("app.py", app);
    project
}

/// The `blastit dev` command of every case: reload on (the default), the loader variables
/// the embedded CPython needs, and the lab budgets the process exports.
fn dev_boot(dir: &Path, port: u16) -> BootCommand {
    dev_boot_with(dir, port, Forwarded::from_process_or_lab_default(), &[])
}

/// [`dev_boot`] with the case's own lab `budgets` and extra `flags`, such as `--no-reload`.
fn dev_boot_with(dir: &Path, port: u16, budgets: Forwarded, flags: &[&str]) -> BootCommand {
    let mut boot = BootCommand::new(BINARY)
        .dir(dir)
        .args(&["dev", "--port", &port.to_string()])
        .args(flags)
        .inherit(&["LD_LIBRARY_PATH", "HOME", "TMPDIR", "PATH"])
        .budgets(budgets)
        .env("BLASTIT_MEM_HIGH_WATERMARK", "100");
    if let Some(shim) = python_shim_dir() {
        boot = boot.env("BLASTIT_PY_SHIM_DIR", shim);
    }
    boot
}

/// Starts `project` on a free port and returns the boot as it runs: it must not have exited.
fn boot_project(project: &Project) -> Running {
    boot_on_free_port(
        |port| dev_boot(&project.dir, port).spawn(port),
        |running: &Running| lost_the_port(&running.transcript()),
    )
}

/// The first-boot promise: the boot announces `ready`, `/` answers the refusal page `500`
/// naming each of `names`, the HTML form names `html_name`, and the process is still alive.
fn serves_the_page_on_first_boot(running: &mut Running, html_name: &str, names: &[&str]) {
    running
        .wait_event("ready", wait::PATIENCE)
        .unwrap_or_else(|text| panic!("a broken first boot is still ready: {text}"));
    let reply: Response = running
        .wait_answer("/", wait::PATIENCE, |reply| reply.status == 500)
        .unwrap_or_else(|text| panic!("the boot never answered the refusal page: {text}"));
    assert_page(&reply, names);
    assert_html_page(
        &running.request("GET", "/", &[("Accept", "text/html")]),
        html_name,
    );
    assert!(
        running
            .child
            .try_wait()
            .expect("the boot's state")
            .is_none(),
        "the boot exited on a broken first boot:\n{}",
        running.transcript()
    );
}

/// A fix save is served: `/` answers `200` with `body`.
fn a_fix_is_served(running: &mut Running, body: &str) {
    running
        .wait_answer("/", wait::PATIENCE, |reply| {
            reply.status == 200 && reply.body == body
        })
        .unwrap_or_else(|text| panic!("the fix is never served as `{body}`: {text}"));
}

/// A syntax error on the app's first boot: the page names the file and the line, and a fix
/// save serves the app.
#[test]
fn a_python_app_with_a_syntax_error_serves_the_refusal_page_on_its_first_boot() {
    let project = project("first-boot-py-syntax", BROKEN_SYNTAX);
    let mut running = boot_project(&project);
    serves_the_page_on_first_boot(&mut running, "app.py", &["app.py", "SyntaxError", "line 2"]);

    project.write("app.py", answering("fixed"));
    a_fix_is_served(&mut running, "fixed");
    running.terminate();
}

/// An import of a module that is not there: the page names the file and the missing module,
/// and creating that module is a save that loads, so the app is served.
#[test]
fn a_python_app_that_imports_a_missing_module_serves_the_page_until_the_module_exists() {
    let project = project("first-boot-py-import", BROKEN_IMPORT);
    let mut running = boot_project(&project);
    serves_the_page_on_first_boot(
        &mut running,
        "app.py",
        &["app.py", "ModuleNotFoundError", "blastit_missing_helpers"],
    );

    project.write("blastit_missing_helpers.py", "BODY = 'helped'\n");
    a_fix_is_served(&mut running, "helped");
    running.terminate();
}

/// An entry that names an attribute the module does not have: the page names the attribute,
/// and a save that defines it is served.
#[test]
fn a_python_entry_naming_a_missing_attribute_serves_the_page_on_its_first_boot() {
    let project = Project::new("first-boot-py-attr");
    project.write(
        "Blastfile",
        "app \"app\"\nentrypoint python \"app:missing\"\n\nview app regex '.*' {\n}\n",
    );
    project.write("app.py", answering("ok"));
    let mut running = boot_project(&project);
    serves_the_page_on_first_boot(&mut running, "missing", &["missing"]);

    project.write(
        "app.py",
        format!("{}missing = application\n", answering("fixed")),
    );
    a_fix_is_served(&mut running, "fixed");
    running.terminate();
}

/// An app whose first import leaves a marker beside it and whose second import raises. The load
/// probe that checks a fix imports it once and passes; the replacement image imports it again.
const SECOND_LOAD_FAILS: &str = r#"import os

MARK = os.path.join(os.path.dirname(os.path.abspath(__file__)), "loaded-once")
if os.path.exists(MARK):
    raise RuntimeError("the second load")
open(MARK, "w").close()


def application(environ, start_response):
    start_response("200 OK", [("Content-Type", "text/plain")])
    return [b"fixed"]
"#;

/// A replacement whose import fails where the probe's import passed is kept too: the page names
/// the failure and the process stays up, so the next save is still checked (#679, a replacement
/// image takes the same first-boot path as the first image).
#[test]
fn a_replacement_whose_import_fails_keeps_the_page_and_stays_up() {
    let project = project("first-boot-py-replacement", BROKEN_SYNTAX);
    let mut running = boot_project(&project);
    serves_the_page_on_first_boot(&mut running, "app.py", &["app.py", "SyntaxError", "line 2"]);

    project.write("app.py", SECOND_LOAD_FAILS);
    let reply = running
        .wait_answer("/", wait::PATIENCE, |reply| {
            reply.status == 500 && reply.body.contains("the second load")
        })
        .unwrap_or_else(|text| panic!("the replacement's refusal never answered: {text}"));
    assert_page(&reply, &["app.py", "the second load"]);
    assert!(
        running
            .child
            .try_wait()
            .expect("the boot's state")
            .is_none(),
        "the replacement exited:\n{}",
        running.transcript()
    );
    running.terminate();
}

/// A dev server bound beyond loopback (`--host 0.0.0.0`, acknowledged with `BLASTIT_DEV_EXPOSE`)
/// answers the first-boot refusal as a plain `500` with no detail: no file, no error text.
#[test]
fn a_dev_server_bound_beyond_loopback_answers_the_first_boot_refusal_as_a_plain_500() {
    let project = project("first-boot-py-exposed", BROKEN_SYNTAX);
    let mut running = boot_on_free_port(
        |port| {
            dev_boot(&project.dir, port)
                .args(&["--host", "0.0.0.0"])
                .env("BLASTIT_DEV_EXPOSE", "1")
                .spawn(port)
        },
        |running: &Running| lost_the_port(&running.transcript()),
    );
    running
        .wait_event("ready", wait::PATIENCE)
        .unwrap_or_else(|text| panic!("a broken first boot is still ready: {text}"));
    let reply = running
        .wait_answer("/", wait::PATIENCE, |reply| reply.status == 500)
        .unwrap_or_else(|text| panic!("the exposed boot never answered: {text}"));
    assert_no_detail(&reply);
    running.terminate();
}

/// Runs `dev` in `dir` on `port` to its end: the exit code, and both streams as one text.
fn run_to_end(dir: &Path, port: u16) -> (Option<i32>, String) {
    run_command_to_end(&dev_boot(dir, port))
}

/// Runs the `dev` `command` to its end: the exit code, and both streams as one text.
fn run_command_to_end(command: &BootCommand) -> (Option<i32>, String) {
    let collected = command.run(wait::PATIENCE);
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&collected.stdout),
        String::from_utf8_lossy(&collected.stderr)
    );
    (collected.status.and_then(|status| status.code()), text)
}

/// A refused boot ends non-zero and never announces `ready`.
fn assert_refused(outcome: &(Option<i32>, String), what: &str) {
    let (code, text) = outcome;
    assert!(
        code.is_some_and(|code| code != 0),
        "{what}: a refused boot exits non-zero, got {code:?}:\n{text}"
    );
    assert!(
        !text.contains("\"event\":\"ready\"") && !text.contains("INFO  ready"),
        "{what}: a refused boot is never ready:\n{text}"
    );
}

/// A port another process holds is not the app's failure: the boot is refused with the
/// port sentence, exactly as before (no page, no listener of its own).
#[test]
fn a_port_already_held_still_refuses_the_boot_at_boot() {
    let project = project("first-boot-py-port", answering("ok").as_str());
    let busy = ports::hold_busy();
    let outcome = run_to_end(&project.dir, busy);
    assert_refused(&outcome, "a held port");
    assert!(
        lost_the_port(&outcome.1),
        "the refusal names the port that is held:\n{}",
        outcome.1
    );
}

/// A `Blastfile` that does not parse is not the app's failure: refused at boot, naming the
/// `Blastfile`.
#[test]
fn a_blastfile_that_does_not_parse_still_refuses_the_boot_at_boot() {
    let project = Project::new("first-boot-py-blastfile");
    project.write(
        "Blastfile",
        "app \"app\"\nentrypoint python \"app:application\"\n\nview app regex '.*' {\n",
    );
    project.write("app.py", answering("ok"));
    let outcome = boot_on_free_port(
        |port| run_to_end(&project.dir, port),
        |outcome: &(Option<i32>, String)| lost_the_port(&outcome.1),
    );
    assert_refused(&outcome, "a Blastfile that does not parse");
    assert!(
        outcome.1.contains("Blastfile"),
        "the refusal names the Blastfile:\n{}",
        outcome.1
    );
}

/// An app's own failure under `--no-reload` is refused at boot, exactly as before live reload
/// kept such a boot up: no watcher exists to serve the page or to see a fix save (#679).
#[test]
fn a_python_app_with_a_syntax_error_is_refused_at_boot_when_reload_is_off() {
    let project = project("first-boot-py-no-reload", BROKEN_SYNTAX);
    let outcome = boot_on_free_port(
        |port| {
            run_command_to_end(&dev_boot_with(
                &project.dir,
                port,
                Forwarded::from_process_or_lab_default(),
                &["--no-reload"],
            ))
        },
        |outcome: &(Option<i32>, String)| lost_the_port(&outcome.1),
    );
    assert_refused(&outcome, "an app's syntax error under --no-reload");
    assert!(
        outcome.1.contains("SyntaxError") && outcome.1.contains("app.py"),
        "the refusal names the app's error and its file:\n{}",
        outcome.1
    );
}

/// An import that never finishes is refused at boot even with reload on: the load watchdog ends
/// the process at its limit, so there is no app to keep serving (#679).
#[test]
fn a_python_app_that_never_finishes_loading_is_refused_at_boot_with_reload_on() {
    let project = project("first-boot-py-hang", "while True:\n    pass\n");
    let outcome = boot_on_free_port(
        |port| {
            run_command_to_end(&dev_boot_with(
                &project.dir,
                port,
                Forwarded::from_pairs(&[(boot::lab::PROBE_TIMEOUT_MS, "2000")]),
                &[],
            ))
        },
        |outcome: &(Option<i32>, String)| lost_the_port(&outcome.1),
    );
    assert_refused(&outcome, "an import that never finishes");
    assert!(
        outcome
            .1
            .contains("the Python app did not finish loading within 2000 ms"),
        "the refusal names the app and the limit:\n{}",
        outcome.1
    );
}

/// A manifest with no entrypoint at all is not the app's failure: refused at boot, naming the
/// callable the app needs (`module:attribute`), because nothing could ever serve it.
#[test]
fn a_manifest_with_no_entrypoint_still_refuses_the_boot_at_boot() {
    let project = Project::new("first-boot-py-no-entry");
    project.write("Blastfile", "app \"app\"\n\nview app regex '.*' {\n}\n");
    project.write("app.py", answering("ok"));
    let outcome = boot_on_free_port(
        |port| run_to_end(&project.dir, port),
        |outcome: &(Option<i32>, String)| lost_the_port(&outcome.1),
    );
    assert_refused(&outcome, "a manifest with no entrypoint");
    assert!(
        outcome.1.contains("WSGI callable"),
        "the refusal names the callable the app needs:\n{}",
        outcome.1
    );
}
