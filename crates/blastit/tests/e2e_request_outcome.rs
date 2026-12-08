#![allow(clippy::unwrap_used, clippy::expect_used)]
#![cfg(any(feature = "node", feature = "python", feature = "php"))]
//! The outcome of a request whose response failed after it began (#647), through the real
//! binary and the real runtimes, read back the two ways a terminal shows it: the `request`
//! event under `BLASTIT_LOG_FORMAT=json`, and the pretty line of the default format.
//!
//! The rule these cases pin: a request is a success only when the view answered it and nothing
//! went wrong after. A handler that fails after its head went out still answers with the status
//! that head carried, so the event and the line carry that status (`200` for a failure after the
//! first write), but the outcome is never `ok`, and the pretty line names the outcome rather than
//! reading as a bare `200`. A handler that throws before it writes a head answers `500`, and the
//! same two forms must not read it as a success. The control case pins the other half: a request
//! that succeeds is logged `ok` with its real status.
//!
//! Cases: a Node handler that throws after its headers and a Node handler that throws
//! synchronously (`node`), a Python generator that raises after its headers and a WSGI app that
//! raises before its headers (`python`, on CPython 3.13 with the `py313` shim), and a PHP script
//! that throws after its headers, plus one that flushes and `exit()`s as the control (`php`, on the
//! host's NTS libphp with its shim). The Python case skips with a line when the interpreter or
//! the shim is absent (as `e2e_python_load.rs` does); the PHP and Node cases need their runtime
//! (as the PHP and Node legs do).
//!
//! The status is read off the wire on a raw connection: a response cut after its head does not
//! parse with the shared reader's chunk framing, and the status line is what was sent. Each
//! failing case boots twice, once per log format, because the format is one environment switch.

#[path = "common/boot.rs"]
#[allow(dead_code)]
mod boot;
#[path = "common/exec.rs"]
#[allow(dead_code)]
mod exec;
#[cfg(feature = "node")]
#[path = "common/node_boot.rs"]
mod node_boot;
#[cfg(feature = "php")]
#[path = "common/php_host.rs"]
#[allow(dead_code)]
mod php_host;
#[path = "common/ports.rs"]
#[allow(dead_code)]
mod ports;
#[path = "common/project.rs"]
#[allow(dead_code)]
mod project;
#[path = "common/views.rs"]
#[allow(dead_code)]
mod views;

use std::io::{Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
#[cfg(feature = "python")]
use std::path::PathBuf;
use std::thread::sleep;
use std::time::{Duration, Instant};

use blastit_testkit::wait;

use boot::{BootCommand, Running};
use ports::{boot_on_free_port, lost_the_port};
use project::Project;

/// The binary cargo built for this suite.
const BINARY: &str = env!("CARGO_BIN_EXE_blastit");

/// The outcomes a `request` event may carry besides `ok` (`blastit_events::Outcome`).
const NOT_OK: [&str; 9] = [
    "unmatched",
    "queue_full",
    "queue_timeout",
    "timeout",
    "view_died",
    "bailed",
    "client_gone",
    "debt_cap",
    "websocket_backlog",
];

/// The Blastfile of a Node app: one view over every path, the first-boot suite's shape.
#[cfg(feature = "node")]
const NODE_BLASTFILE: &str = "entrypoint node \"handler.mjs\"\n\nview page GET \"/*\" {}\n";

/// A Node handler with one case per path. `/after-headers` writes its head and first chunk,
/// then throws off the request path; `/sync-throw` throws before it writes anything; `/ok`
/// answers.
#[cfg(feature = "node")]
const NODE_HANDLER: &str = "export const handler = (req, res) => {\n\
  if (req.url.startsWith('/after-headers')) {\n\
    res.writeHead(200, { 'content-type': 'text/plain' });\n\
    res.write('part1');\n\
    setImmediate(() => { throw new Error('after headers boom'); });\n\
    return;\n\
  }\n\
  if (req.url.startsWith('/sync-throw')) {\n\
    throw new Error('sync boom');\n\
  }\n\
  res.end('ok');\n\
};\n";

/// The Blastfile of a WSGI app: one view over every path.
#[cfg(feature = "python")]
const PYTHON_BLASTFILE: &str = "app \"app\"\nentrypoint python \"app:application\"\n\n\
                                view app regex '.*' {\n}\n";

/// A WSGI app whose `/gen-mid` generator raises after the first chunk, the head already sent.
#[cfg(feature = "python")]
const PYTHON_APP: &str = r#"def application(environ, start_response):
    start_response('200 OK', [('Content-Type', 'text/plain')])
    if environ.get('PATH_INFO') == '/gen-mid':
        def body():
            yield b'part1'
            raise RuntimeError('mid-stream boom')
        return body()
    return [b'ok']
"#;

/// A WSGI app whose `/sync-raise` raises before it starts its response, so no head ever leaves
/// the app; every other path (`/ok`, which the boot waits for) answers `200`.
#[cfg(feature = "python")]
const PYTHON_SYNC_APP: &str = "def application(environ, start_response):\n    \
    if environ.get('PATH_INFO') == '/sync-raise':\n        raise RuntimeError('sync boom')\n    \
    start_response('200 OK', [('Content-Type', 'text/plain')])\n    return [b'ok']\n";

/// A PHP script that writes its first output, flushes it, and `exit()`s: a contained bailout
/// whose response completed.
#[cfg(feature = "php")]
const PHP_EXIT_APP: &str =
    "<?php\nheader('Content-Type: text/plain');\necho 'part1';\nflush();\nexit;\n";

/// The Blastfile of a PHP app: one view over every path, served by the front controller.
#[cfg(feature = "php")]
const PHP_MANIFEST: &str = "entrypoint php \"public/index.php\"\n\nview app regex '.*' {\n}\n";

/// A PHP front controller whose `/after-headers` throws after its first output.
#[cfg(feature = "php")]
const PHP_APP: &str = "<?php\n\
$segment = basename((string) ($_SERVER['PATH_INFO'] ?? '/'));\n\
if ($segment === 'after-headers') {\n\
    header('Content-Type: text/plain');\n\
    echo 'part1';\n\
    flush();\n\
    throw new RuntimeException('after headers boom');\n\
}\n\
echo 'ok';\n";

/// A fresh project under this run's scratch base, its files `0644` (the pins refuse a writable
/// entry), kept with its files when the case panics.
fn project(tag: &str, blastfile: &str, files: &[(&str, &str)]) -> Project {
    let project = Project::new(tag);
    let mut all = vec![("Blastfile", blastfile)];
    all.extend_from_slice(files);
    for (name, body) in all {
        let path = project.write(name, body);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))
            .expect("a fixture mode");
    }
    project
}

/// `blastit dev` on `dir` at `port`: JSON events when `json`, the pretty default otherwise,
/// and no reload, so the app is the one under test.
fn boot_command(dir: &Path, port: u16, json: bool) -> BootCommand {
    let mut command = BootCommand::new(BINARY)
        .dir(dir)
        .args(&["dev", "--no-reload", "--port", &port.to_string()])
        .inherit(&["LD_LIBRARY_PATH", "HOME", "TMPDIR", "PATH"])
        .budgets(boot::lab::Forwarded::from_pairs(&[]))
        .env("BLASTIT_MEM_HIGH_WATERMARK", "100");
    if json {
        command = command.env("BLASTIT_LOG_FORMAT", "json");
    }
    command
}

/// A boot of `dir` in the chosen format with `env` on top, answering `GET /ok` with `200`
/// before it is returned. `/ok` is a request of its own, so the boot's log holds it too.
fn serving(dir: &Path, json: bool, env: &[(&str, String)]) -> Running {
    let mut running = boot_on_free_port(
        |port| {
            let mut command = boot_command(dir, port, json);
            for (name, value) in env {
                command = command.env(name, value);
            }
            command.spawn(port)
        },
        |running| lost_the_port(&running.transcript()),
    );
    let _ready = running
        .wait_answer("/ok", wait::PATIENCE, |reply| reply.status == 200)
        .unwrap_or_else(|text| panic!("the boot never served /ok:\n{text}"));
    running
}

/// The status line of `GET path` on a fresh connection, read to the end. A response cut after
/// its head still has its status line, which is the status as sent.
fn status_as_sent(port: u16, path: &str) -> u16 {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect to the boot");
    stream
        .set_read_timeout(Some(views::REQUEST_TIMEOUT))
        .expect("a read timeout");
    let wire =
        format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    stream
        .write_all(wire.as_bytes())
        .expect("write the request");
    let mut raw = Vec::new();
    // The cut at the end of a failed body may surface as a read error after the head
    // arrived: whatever came is still read, and the status line is checked below.
    let _ = stream.read_to_end(&mut raw);
    let text = String::from_utf8_lossy(&raw).into_owned();
    text.lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .unwrap_or_else(|| panic!("no status line for GET {path}: {text:?}"))
}

/// The `request` event for `path` that the boot logged (JSON stdout), once it is logged.
fn request_event(running: &Running, path: &str) -> serde_json::Value {
    let deadline = Instant::now() + wait::PATIENCE;
    loop {
        if let Some(event) = running
            .events("request")
            .into_iter()
            .find(|event| event["path"] == path)
        {
            return event;
        }
        assert!(
            Instant::now() < deadline,
            "no request event for {path}:\n{}",
            running.transcript()
        );
        sleep(Duration::from_millis(50));
    }
}

/// The pretty `request` line for `path`, once the boot has written it (either stream).
fn pretty_request_line(running: &Running, path: &str) -> String {
    let needle = format!("GET {path} →");
    let deadline = Instant::now() + wait::PATIENCE;
    loop {
        if let Some(line) = running
            .transcript()
            .lines()
            .find(|line| line.contains(&needle))
        {
            return line.to_owned();
        }
        assert!(
            Instant::now() < deadline,
            "no pretty request line for {path}:\n{}",
            running.transcript()
        );
        sleep(Duration::from_millis(50));
    }
}

/// Whether a pretty request line reads as a success: a `2xx`/`3xx` status and no outcome word.
/// A failed request carries its outcome after the status (`→ app  200 view_died  325.7ms`).
fn reads_as_success(line: &str) -> bool {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    let status_ok = tokens
        .iter()
        .find_map(|token| token.parse::<u16>().ok())
        .is_some_and(|code| (200..400).contains(&code));
    status_ok && !tokens.iter().any(|token| NOT_OK.contains(token))
}

/// The failing request `path` of the app in `dir`, checked in both forms a terminal shows it.
/// `status` is the status the head carried. JSON: the wire carries `status`, the event agrees,
/// and its outcome is not `ok`. Pretty: the line does not read as a success.
#[cfg(any(feature = "node", feature = "python", feature = "php"))]
fn assert_failure_is_not_success(dir: &Path, path: &str, status: u16, env: &[(&str, String)]) {
    let json = serving(dir, true, env);
    assert_eq!(
        status_as_sent(json.port, path),
        status,
        "the status on the wire for GET {path}:\n{}",
        json.transcript()
    );
    let event = request_event(&json, path);
    assert_eq!(
        event["status"],
        status,
        "the request event carries the status as sent: {event}\n{}",
        json.transcript()
    );
    assert_ne!(
        event["outcome"],
        "ok",
        "a failed response must not be logged as ok: {event}\n{}",
        json.transcript()
    );
    drop(json);

    let pretty = serving(dir, false, env);
    let _sent = status_as_sent(pretty.port, path);
    let line = pretty_request_line(&pretty, path);
    assert!(
        !reads_as_success(&line),
        "the pretty request line reads as a success: {line}\n{}",
        pretty.transcript()
    );
}

/// A Node view whose handler throws after its headers: the status is the `200` the head carried,
/// and the request is not logged as `ok` (#647).
#[cfg(feature = "node")]
#[test]
fn a_node_view_that_fails_after_its_headers_logs_the_status_as_sent_and_not_ok() {
    let node = node_boot::nodes_under_test().remove(0);
    let project = project(
        "node-after-headers",
        NODE_BLASTFILE,
        &[("handler.mjs", NODE_HANDLER)],
    );
    let env = [("BLASTIT_NODE", node.path.display().to_string())];
    assert_failure_is_not_success(&project.dir, "/after-headers", 200, &env);
}

/// A Node handler that throws synchronously before it writes anything: the answer is `500`, and
/// the request is not logged as `ok` (#647).
#[cfg(feature = "node")]
#[test]
fn a_node_handler_that_throws_synchronously_logs_a_failure_not_ok() {
    let node = node_boot::nodes_under_test().remove(0);
    let project = project(
        "node-sync-throw",
        NODE_BLASTFILE,
        &[("handler.mjs", NODE_HANDLER)],
    );
    let env = [("BLASTIT_NODE", node.path.display().to_string())];
    assert_failure_is_not_success(&project.dir, "/sync-throw", 500, &env);
}

/// A successful Node request is logged `ok` with the status it really had (the control of the
/// failing cases above).
#[cfg(feature = "node")]
#[test]
fn a_successful_node_request_logs_outcome_ok_with_its_real_status() {
    let node = node_boot::nodes_under_test().remove(0);
    let project = project(
        "node-ok-control",
        NODE_BLASTFILE,
        &[("handler.mjs", NODE_HANDLER)],
    );
    let env = [("BLASTIT_NODE", node.path.display().to_string())];
    let running = serving(&project.dir, true, &env);
    let event = request_event(&running, "/ok");
    assert_eq!(
        event["status"], 200,
        "the success keeps its status: {event}"
    );
    assert_eq!(event["outcome"], "ok", "the success is logged ok: {event}");
}

/// The CPython 3.13 the WSGI case boots with: `BLASTIT_TEST_PYTHON_313`, else the one `uv` finds.
#[cfg(feature = "python")]
fn python_313() -> Option<PathBuf> {
    let path = match std::env::var_os("BLASTIT_TEST_PYTHON_313") {
        Some(path) => PathBuf::from(path),
        None => exec::uv_find("3.13")?,
    };
    path.is_file()
        .then(|| std::fs::canonicalize(&path).unwrap_or(path))
}

/// `target/py-sapi`, where `make py-sapi` writes the per-minor CPython shims.
#[cfg(feature = "python")]
fn python_shim_dir() -> Option<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/py-sapi");
    dir.is_dir().then_some(dir)
}

/// A WSGI generator that raises after its first chunk: the head was `200`, and the request is
/// not logged as `ok` (#647).
#[cfg(feature = "python")]
#[test]
fn a_python_generator_that_raises_after_headers_logs_the_status_as_sent_and_not_ok() {
    let Some(python) = python_313() else {
        eprintln!(
            "SKIP a_python_generator_that_raises_after_headers_logs_the_status_as_sent_and_not_ok: \
             no CPython 3.13 (uv python install 3.13, or set BLASTIT_TEST_PYTHON_313)"
        );
        return;
    };
    let Some(shim) = python_shim_dir() else {
        eprintln!(
            "SKIP a_python_generator_that_raises_after_headers_logs_the_status_as_sent_and_not_ok: \
             no target/py-sapi (run make py-sapi)"
        );
        return;
    };
    let project = project(
        "python-gen-mid",
        PYTHON_BLASTFILE,
        &[("app.py", PYTHON_APP)],
    );
    let env = [
        ("BLASTIT_PYTHON", python.display().to_string()),
        ("BLASTIT_PY_SHIM_DIR", shim.display().to_string()),
    ];
    assert_failure_is_not_success(&project.dir, "/gen-mid", 200, &env);
}

/// A WSGI app that raises before its headers: the runtime answers `500`, and the request is not
/// logged as `ok` (#647).
#[cfg(feature = "python")]
#[test]
fn a_python_app_that_raises_before_its_headers_logs_a_failure_not_ok() {
    let Some(python) = python_313() else {
        eprintln!(
            "SKIP a_python_app_that_raises_before_its_headers_logs_a_failure_not_ok: \
             no CPython 3.13 (uv python install 3.13, or set BLASTIT_TEST_PYTHON_313)"
        );
        return;
    };
    let Some(shim) = python_shim_dir() else {
        eprintln!(
            "SKIP a_python_app_that_raises_before_its_headers_logs_a_failure_not_ok: \
             no target/py-sapi (run make py-sapi)"
        );
        return;
    };
    let project = project(
        "python-sync-raise",
        PYTHON_BLASTFILE,
        &[("app.py", PYTHON_SYNC_APP)],
    );
    let env = [
        ("BLASTIT_PYTHON", python.display().to_string()),
        ("BLASTIT_PY_SHIM_DIR", shim.display().to_string()),
    ];
    assert_failure_is_not_success(&project.dir, "/sync-raise", 500, &env);
}

/// A PHP script that writes, flushes and `exit()`s: a contained bailout whose response completed,
/// so it is still a success with the status it sent (the control of the fatal case, #647).
#[cfg(feature = "php")]
#[test]
fn a_php_exit_after_output_still_logs_outcome_ok() {
    let host = php_host::require_host_php("PHP exit outcome");
    let project = project(
        "php-exit-after-output",
        PHP_MANIFEST,
        &[("public/index.php", PHP_EXIT_APP)],
    );
    let env = [
        ("BLASTIT_LIBPHP", host.libphp.display().to_string()),
        (
            "BLASTIT_PHP_SHIM_DIR",
            host.shim
                .parent()
                .expect("a shim directory")
                .display()
                .to_string(),
        ),
    ];
    let running = serving(&project.dir, true, &env);
    assert_eq!(
        status_as_sent(running.port, "/exit-after-output"),
        200,
        "the status on the wire:\n{}",
        running.transcript()
    );
    let event = request_event(&running, "/exit-after-output");
    assert_eq!(
        event["status"], 200,
        "exit() after output keeps the status it sent: {event}"
    );
    assert_eq!(
        event["outcome"],
        "ok",
        "exit() after output completed its response, so it is ok: {event}\n{}",
        running.transcript()
    );
}

/// A PHP fatal after its first output cuts the response: the client has the `200` the head carried,
/// and the request is `view_died`, never `ok` (#647).
#[cfg(feature = "php")]
#[test]
fn a_php_throw_after_headers_is_cut_and_logged_view_died() {
    let host = php_host::require_host_php("PHP fatal after headers");
    let project = project(
        "php-fatal-cut",
        PHP_MANIFEST,
        &[("public/index.php", PHP_APP)],
    );
    let env = [
        ("BLASTIT_LIBPHP", host.libphp.display().to_string()),
        (
            "BLASTIT_PHP_SHIM_DIR",
            host.shim
                .parent()
                .expect("a shim directory")
                .display()
                .to_string(),
        ),
    ];
    let running = serving(&project.dir, true, &env);
    assert_eq!(
        status_as_sent(running.port, "/after-headers"),
        200,
        "the head went out as 200:\n{}",
        running.transcript()
    );
    let event = request_event(&running, "/after-headers");
    assert_eq!(
        event["status"], 200,
        "the event carries the status the head sent: {event}"
    );
    assert_eq!(
        event["outcome"],
        "view_died",
        "a fatal after the head cuts the response, so it is view_died: {event}\n{}",
        running.transcript()
    );
}

/// A PHP script that throws after its first output: the head was `200`, and the request is not
/// logged as `ok` (#647). The host's NTS libphp and shim are required (as the PHP legs require).
#[cfg(feature = "php")]
#[test]
fn a_php_throw_after_headers_logs_the_status_as_sent_and_not_ok() {
    let host = php_host::require_host_php("PHP request outcome");
    let project = project(
        "php-after-headers",
        PHP_MANIFEST,
        &[("public/index.php", PHP_APP)],
    );
    let env = [
        ("BLASTIT_LIBPHP", host.libphp.display().to_string()),
        (
            "BLASTIT_PHP_SHIM_DIR",
            host.shim
                .parent()
                .expect("a shim directory")
                .display()
                .to_string(),
        ),
    ];
    assert_failure_is_not_success(&project.dir, "/after-headers", 200, &env);
}
