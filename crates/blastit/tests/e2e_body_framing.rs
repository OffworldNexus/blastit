//! Body framing for every view (issue #297, finding F6), driven through the real
//! `blastit dev` over a raw TCP socket.
//!
//! The front end reads a `Transfer-Encoding: chunked` request whole, up to
//! `max_body_bytes`, before its stream opens, and forwards it with an exact
//! `Content-Length` and no `Transfer-Encoding`. Every view therefore gets the same
//! framing a fixed-length request has: `CONTENT_LENGTH` equal to the decoded
//! length, no `HTTP_TRANSFER_ENCODING`, and the complete body. This holds for a
//! plain WSGI view, for Flask and Django running on one, and for a PHP view (whose
//! `php://input` is that same body, `"0"` for an empty chunked body).
//!
//! Every case is graded on each field, so one run records the whole picture: each
//! failure names the view, the case and what the view saw.
//!
//! Routes are `body raw unvalidated`: the body crosses the scheduler without a
//! codec, so what the view sees is the framing alone. A host without CPython 3.14,
//! without the NTS `libphp` + shim, or without the framework named by
//! `BLASTIT_TEST_FRAMEWORK_PYTHON`, prints a `SKIP` line and passes that leg, as
//! `e2e_cli` does; `make rs-test` builds both shims first, so a witness exists there.

#![allow(clippy::unwrap_used, clippy::expect_used)]
#![cfg(any(feature = "python", feature = "php"))]

use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// The exec helpers this suite shares with the others (`inherit`, `spawn`, `uv_find`).
#[path = "common/exec.rs"]
#[allow(dead_code)]
mod exec;
/// The host's NTS `libphp` and shim, resolved without `blastit`.
#[cfg(feature = "php")]
#[path = "common/php_host.rs"]
#[allow(dead_code)]
mod php_host;
#[path = "common/ports.rs"]
mod ports;
#[path = "common/project.rs"]
mod project;

use ports::{boot_on_free_port, lost_the_port};
use project::Project;

/// The binary cargo built for this suite.
const BINARY: &str = env!("CARGO_BIN_EXE_blastit");
/// The body every plain case sends: 70 000 ASCII bytes, so the chunked case's
/// large chunk is bigger than one 64 KiB read.
const BODY_LEN: usize = 70_000;
/// The route every case posts to.
const UPLOAD: &str = "/upload";
/// The `Content-Type` every plain case sends, echoed back by every view.
const OCTETS: &str = "application/octet-stream";
/// How long a boot may take to answer a request.
const BOOT_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a boot may take to leave after `SIGTERM`.
const STOP_TIMEOUT: Duration = Duration::from_secs(10);
/// How long one exchange may take once the socket is open.
const READ_TIMEOUT: Duration = Duration::from_secs(10);

/// The WSGI view: echoes what `environ` says about the body, and the body.
#[cfg(feature = "python")]
const WSGI_MANIFEST: &str = "app \"app\"\nentrypoint python \"app:app\"\n\nview upload POST \"/upload\" {\n    body raw unvalidated\n}\n";

/// The same route as [`WSGI_MANIFEST`], with no body policy at all.
#[cfg(feature = "python")]
const NO_POLICY_MANIFEST: &str =
    "app \"app\"\nentrypoint python \"app:app\"\n\nview upload POST \"/upload\" {}\n";

/// The same route as [`WSGI_MANIFEST`], with a `json` body policy.
#[cfg(feature = "python")]
const JSON_MANIFEST: &str = "app \"app\"\nentrypoint python \"app:app\"\n\nview upload POST \"/upload\" {\n    body json\n}\n";

/// Reads the body to its end in pieces, as a streaming app does.
#[cfg(feature = "python")]
const WSGI_APP: &str = r#"import json


def app(environ, start_response):
    stream = environ["wsgi.input"]
    pieces = []
    while True:
        piece = stream.read(8192)
        if not piece:
            break
        pieces.append(piece)
    body = b"".join(pieces)
    answer = {
        "content_length": environ.get("CONTENT_LENGTH"),
        "content_type": environ.get("CONTENT_TYPE"),
        "transfer_encoding": environ.get("HTTP_TRANSFER_ENCODING"),
        "input_terminated": environ.get("wsgi.input_terminated"),
        "body_len": len(body),
        "bytes_read": sum(len(piece) for piece in pieces),
        "body": body.decode("latin-1"),
    }
    out = json.dumps(answer).encode("ascii")
    start_response("200 OK", [("Content-Type", "application/json"),
                              ("Content-Length", str(len(out)))])
    return [out]
"#;

/// The PHP view: echoes what `$_SERVER` says about the body, and the body.
#[cfg(feature = "php")]
const PHP_MANIFEST: &str = "entrypoint php \"public/index.php\"\n\nview upload POST \"/upload\" {\n    body raw unvalidated\n}\n";

/// The same answer as the WSGI app, from `$_SERVER` and `php://input`.
#[cfg(feature = "php")]
const PHP_APP: &str = r#"<?php
$body = file_get_contents('php://input');
header('Content-Type: application/json');
echo json_encode([
    'content_length' => $_SERVER['CONTENT_LENGTH'] ?? null,
    'content_type' => $_SERVER['CONTENT_TYPE'] ?? null,
    'transfer_encoding' => $_SERVER['HTTP_TRANSFER_ENCODING'] ?? null,
    'body_len' => strlen($body),
    'bytes_read' => strlen($body),
    'body' => $body,
]);
"#;

/// Flask, unmodified: the view reads the body with `request.get_data()`.
#[cfg(feature = "python")]
const FLASK_MANIFEST: &str = "app \"upload\"\nentrypoint python \"flask_app:app\"\n\nview upload POST \"/upload\" {\n    body raw unvalidated\n}\n";

#[cfg(feature = "python")]
const FLASK_APP: &str = r#"from flask import Flask, jsonify, request

app = Flask(__name__)


@app.post("/upload")
def upload():
    data = request.get_data()
    return jsonify(
        content_length=request.environ.get("CONTENT_LENGTH"),
        content_type=request.environ.get("CONTENT_TYPE"),
        transfer_encoding=request.environ.get("HTTP_TRANSFER_ENCODING"),
        input_terminated=request.environ.get("wsgi.input_terminated"),
        body_len=len(data),
        bytes_read=len(data),
        body=data.decode("latin-1"),
    )
"#;

/// Django, unmodified: a project of four files, the view reads `request.body`.
#[cfg(feature = "python")]
const DJANGO_MANIFEST: &str = "app \"upload\"\nentrypoint python \"djsite.wsgi:application\"\n\nview upload POST \"/upload\" {\n    body raw unvalidated\n}\n";

#[cfg(feature = "python")]
const DJANGO_FILES: [(&str, &str); 4] = [
    ("djsite/__init__.py", ""),
    (
        "djsite/settings.py",
        "SECRET_KEY = \"body-framing-test-only\"\nDEBUG = False\nALLOWED_HOSTS = [\"*\"]\nROOT_URLCONF = \"djsite.urls\"\nINSTALLED_APPS = []\nMIDDLEWARE = []\nUSE_TZ = True\n",
    ),
    (
        "djsite/urls.py",
        r#"from django.http import JsonResponse
from django.urls import path


def upload(request):
    data = request.body
    return JsonResponse({
        "content_length": request.META.get("CONTENT_LENGTH"),
        "content_type": request.META.get("CONTENT_TYPE"),
        "transfer_encoding": request.META.get("HTTP_TRANSFER_ENCODING"),
        "input_terminated": request.META.get("wsgi.input_terminated"),
        "body_len": len(data),
        "bytes_read": len(data),
        "body": data.decode("latin-1"),
    })


urlpatterns = [path("upload", upload)]
"#,
    ),
    (
        "djsite/wsgi.py",
        r#"import os

from django.core.wsgi import get_wsgi_application

os.environ.setdefault("DJANGO_SETTINGS_MODULE", "djsite.settings")
application = get_wsgi_application()
"#,
    ),
];

/// The request line and headers of one `POST /upload`, with the framing header
/// the case states and the `Content-Type` every view echoes.
fn request_head(framing: &str, content_type: &str) -> Vec<u8> {
    format!(
        "POST {UPLOAD} HTTP/1.1\r\nHost: 127.0.0.1\r\n{framing}Content-Type: {content_type}\r\n\
         Connection: close\r\n\r\n"
    )
    .into_bytes()
}

/// The body every plain case sends: `BODY_LEN` ASCII letters.
fn payload() -> Vec<u8> {
    let letters = b"abcdefghijklmnopqrstuvwxyz";
    (0..BODY_LEN)
        .map(|index| letters[index % letters.len()])
        .collect()
}

/// `payload` cut into the three chunks the chunked case sends: five bytes, then
/// `BODY_LEN - 10` bytes in one chunk, then five bytes.
fn chunks(payload: &[u8]) -> Vec<&[u8]> {
    let sizes = [5, BODY_LEN - 10, 5];
    let mut at = 0;
    sizes
        .iter()
        .map(|&size| {
            let piece = &payload[at..at + size];
            at += size;
            piece
        })
        .collect()
}

/// A `POST` whose body is `pieces`, chunk-encoded, with its terminating chunk.
fn chunked_request(pieces: &[&[u8]]) -> Vec<u8> {
    let mut request = request_head("Transfer-Encoding: chunked\r\n", OCTETS);
    for piece in pieces {
        request.extend_from_slice(format!("{:x}\r\n", piece.len()).as_bytes());
        request.extend_from_slice(piece);
        request.extend_from_slice(b"\r\n");
    }
    request.extend_from_slice(b"0\r\n\r\n");
    request
}

/// A `POST` whose body is `payload`, sized by `Content-Length`.
fn sized_request(payload: &[u8]) -> Vec<u8> {
    let mut request = request_head(&format!("Content-Length: {}\r\n", payload.len()), OCTETS);
    request.extend_from_slice(payload);
    request
}

/// A chunked `POST` whose framing the second decoder would most likely get wrong:
/// a chunk extension, a trailer field after the last chunk, and a body that is
/// itself a complete chunked stream. Returns the request and the body it must
/// decode to, exactly.
fn hostile_request() -> (Vec<u8>, Vec<u8>) {
    let nested: &[u8] = b"5\r\nhello\r\n0\r\n\r\n";
    let mut request = request_head("Transfer-Encoding: chunked\r\n", OCTETS);
    request.extend_from_slice(b"5;ext=1\r\nhello\r\n");
    request.extend_from_slice(format!("{:x};ext=2\r\n", nested.len()).as_bytes());
    request.extend_from_slice(nested);
    request.extend_from_slice(b"\r\n0\r\nX-T: v\r\n\r\n");
    let mut body = b"hello".to_vec();
    body.extend_from_slice(nested);
    (request, body)
}

/// One request the boot is driven with, and the body it must read.
struct Case {
    name: &'static str,
    request: Vec<u8>,
    body: Vec<u8>,
}

/// The four cases every runtime is driven with.
fn cases() -> Vec<Case> {
    let payload = payload();
    let pieces = chunks(&payload);
    let (hostile, hostile_body) = hostile_request();
    vec![
        Case {
            name: "chunked",
            request: chunked_request(&pieces),
            body: payload.clone(),
        },
        Case {
            name: "content-length",
            request: sized_request(&payload),
            body: payload,
        },
        Case {
            name: "chunked-empty",
            request: chunked_request(&[]),
            body: Vec::new(),
        },
        Case {
            name: "chunked-hostile",
            request: hostile,
            body: hostile_body,
        },
    ]
}

/// Whether `needle` occurs in `haystack`.
fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// The status and the body of one raw response, de-chunked when it is chunked.
fn parse_response(raw: &[u8]) -> Option<(u16, Vec<u8>)> {
    let split = find(raw, b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&raw[..split]).to_ascii_lowercase();
    let status = head
        .lines()
        .next()?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()?;
    let rest = &raw[split + 4..];
    let body = if head.contains("transfer-encoding: chunked") {
        dechunk(rest)?
    } else {
        rest.to_vec()
    };
    Some((status, body))
}

/// The bytes of a chunked body, from its size lines.
fn dechunk(mut rest: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let line_end = find(rest, b"\r\n")?;
        let line = std::str::from_utf8(&rest[..line_end]).ok()?;
        let size = usize::from_str_radix(line.split(';').next()?.trim(), 16).ok()?;
        rest = &rest[line_end + 2..];
        if size == 0 {
            return Some(out);
        }
        out.extend_from_slice(rest.get(..size)?);
        rest = rest.get(size + 2..)?;
    }
}

/// One request on a fresh connection, answered with its status and body, or
/// `None` while the boot does not answer. A write that fails is the answer
/// arriving before the body was sent (a refusal), so the response is still read.
fn exchange(port: u16, request: &[u8]) -> Option<(u16, Vec<u8>)> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).ok()?;
    stream.set_read_timeout(Some(READ_TIMEOUT)).ok()?;
    let _ = stream.write_all(request);
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).ok()?;
    parse_response(&raw)
}

/// `target/py-sapi`, where `make py-sapi` writes the per-minor CPython shims.
fn python_shim_dir() -> Option<PathBuf> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/py-sapi");
    dir.is_dir().then_some(dir)
}

/// The CPython 3.14 interpreter the WSGI legs boot with: `BLASTIT_TEST_PYTHON_314`,
/// else the one `uv` finds.
#[cfg(feature = "python")]
fn python_314() -> Option<PathBuf> {
    let path = match std::env::var_os("BLASTIT_TEST_PYTHON_314") {
        Some(path) => PathBuf::from(path),
        None => exec::uv_find("3.14")?,
    };
    path.is_file()
        .then(|| std::fs::canonicalize(&path).unwrap_or(path))
}

/// The interpreter a framework leg boots with: `BLASTIT_TEST_FRAMEWORK_PYTHON`,
/// a CPython 3.14 that has `module` installed. The suite provisions no framework;
/// a host without one prints a `SKIP` line instead.
#[cfg(feature = "python")]
fn framework_python(module: &str) -> Option<PathBuf> {
    let path = PathBuf::from(std::env::var_os("BLASTIT_TEST_FRAMEWORK_PYTHON")?);
    let importable = Command::new(&path)
        .args(["-c", &format!("import {module}")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    importable.then_some(path)
}

/// A running `blastit dev` on loopback. Its streams go to files in the project,
/// and it is stopped (`SIGTERM`, then `SIGKILL` past [`STOP_TIMEOUT`]) on drop.
struct Boot {
    child: Child,
    port: u16,
    stdout: PathBuf,
    stderr: PathBuf,
}

impl Boot {
    /// Boots `blastit dev` in `project` with `extra` on top of a scrubbed
    /// environment, the same one every boot of this suite runs under, and waits
    /// until it announces `ready`. A boot that lost its port to another process
    /// is retried on a fresh one.
    fn start(project: &Project, extra: &[(&str, String)]) -> Self {
        boot_on_free_port(
            |port| Self::try_start(project, extra, port),
            |booted: &Result<Self, String>| booted.as_ref().is_err_and(|text| lost_the_port(text)),
        )
        .unwrap_or_else(|text| panic!("{text}"))
    }

    /// One boot on `port`: `Ok` once it announces `ready`, `Err` with its output
    /// when it exited first or was not ready within [`BOOT_TIMEOUT`].
    fn try_start(project: &Project, extra: &[(&str, String)], port: u16) -> Result<Self, String> {
        let stdout = project.path("dev.stdout.log");
        let stderr = project.path("dev.stderr.log");
        let mut command = Command::new(BINARY);
        command
            .current_dir(&project.dir)
            .env_clear()
            .env("BLASTIT_MEM_HIGH_WATERMARK", "100")
            .arg("dev")
            .arg("--no-reload")
            .arg("--port")
            .arg(port.to_string())
            .stdin(Stdio::null())
            .stdout(File::create(&stdout).expect("the boot's stdout log"))
            .stderr(File::create(&stderr).expect("the boot's stderr log"));
        exec::inherit(&mut command, &["LD_LIBRARY_PATH", "HOME", "TMPDIR", "PATH"]);
        if let Some(shim) = python_shim_dir() {
            command.env("BLASTIT_PY_SHIM_DIR", shim);
        }
        for (name, value) in extra {
            command.env(name, value);
        }
        let child = exec::spawn(&mut command).expect("spawn `blastit dev`");
        let mut boot = Self {
            child,
            port,
            stdout,
            stderr,
        };
        let deadline = Instant::now() + BOOT_TIMEOUT;
        // Ready is the child's own line, not a connect: a foreign listener on the
        // port would accept one while this boot exits on EADDRINUSE.
        while !boot.announced_ready() {
            if let Ok(Some(status)) = boot.child.try_wait() {
                return Err(format!(
                    "`blastit dev` exited ({status}) before `ready`:\n{}",
                    boot.log()
                ));
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "`blastit dev` was not ready within {BOOT_TIMEOUT:?}:\n{}",
                    boot.log()
                ));
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        Ok(boot)
    }

    /// Whether the boot has printed `ready` on either stream, in JSON or pretty
    /// form.
    fn announced_ready(&self) -> bool {
        [&self.stdout, &self.stderr].into_iter().any(|path| {
            let text = fs::read_to_string(path).unwrap_or_default();
            text.contains("\"event\":\"ready\"") || text.contains("INFO  ready")
        })
    }

    /// The answer to `request` once the boot serves it. Panics with the boot's own
    /// output when it exits, or when the deadline passes first.
    fn answer(&mut self, request: &[u8]) -> (u16, Vec<u8>) {
        let deadline = Instant::now() + BOOT_TIMEOUT;
        loop {
            if let Some(answer) = exchange(self.port, request) {
                return answer;
            }
            if let Ok(Some(status)) = self.child.try_wait() {
                panic!(
                    "`blastit dev` exited ({status}) before it answered:\n{}",
                    self.log()
                );
            }
            assert!(
                Instant::now() < deadline,
                "`blastit dev` did not answer within {BOOT_TIMEOUT:?}:\n{}",
                self.log()
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    /// Everything the boot wrote on either stream.
    fn log(&self) -> String {
        let read = |path: &PathBuf| std::fs::read_to_string(path).unwrap_or_default();
        format!(
            "stdout:\n{}\nstderr:\n{}",
            read(&self.stdout),
            read(&self.stderr)
        )
    }
}

impl Drop for Boot {
    fn drop(&mut self) {
        let pid = rustix::process::Pid::from_child(&self.child);
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
        let deadline = Instant::now() + STOP_TIMEOUT;
        while self.child.try_wait().ok().flatten().is_none() {
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                let _ = self.child.wait();
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

/// Records one `want`/`got` mismatch, naming the view and the case.
fn grade(failures: &mut Vec<String>, label: &str, field: &str, want: &Value, got: &Value) {
    if want != got {
        failures.push(format!("{label}: {field} want {want}, got {got}"));
    }
}

/// Prints what the view saw for `case` (the before-state), then grades every
/// field the view must be given.
///
/// What every view must be given: `CONTENT_LENGTH` is the decoded length, for a
/// chunked body as for a `Content-Length` one (the front end buffers a chunked
/// body and states its length), and no `Transfer-Encoding` reaches the view.
fn grade_case(
    failures: &mut Vec<String>,
    runtime: &str,
    case: &Case,
    (status, body): (u16, &[u8]),
    wsgi: bool,
) {
    let seen: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    eprintln!(
        "observed {runtime} {}: status={status} CONTENT_LENGTH={} CONTENT_TYPE={} \
         HTTP_TRANSFER_ENCODING={} wsgi.input_terminated={} body_len={}",
        case.name,
        seen["content_length"],
        seen["content_type"],
        seen["transfer_encoding"],
        seen["input_terminated"],
        seen["body_len"]
    );
    let label = format!("{runtime} {}", case.name);
    grade(failures, &label, "status", &json!(200), &json!(status));
    grade(
        failures,
        &label,
        "CONTENT_LENGTH",
        &json!(case.body.len().to_string()),
        &seen["content_length"],
    );
    grade(
        failures,
        &label,
        "CONTENT_TYPE",
        &json!(OCTETS),
        &seen["content_type"],
    );
    grade(
        failures,
        &label,
        "HTTP_TRANSFER_ENCODING",
        &Value::Null,
        &seen["transfer_encoding"],
    );
    if wsgi {
        grade(
            failures,
            &label,
            "wsgi.input_terminated",
            &json!(true),
            &seen["input_terminated"],
        );
    }
    grade(
        failures,
        &label,
        "body_len",
        &json!(case.body.len()),
        &seen["body_len"],
    );
    grade(
        failures,
        &label,
        "bytes_read",
        &json!(case.body.len()),
        &seen["bytes_read"],
    );
    let want_body = String::from_utf8_lossy(&case.body).into_owned();
    let got_body = seen["body"].as_str().unwrap_or_default();
    if got_body != want_body {
        let first = want_body
            .bytes()
            .zip(got_body.bytes())
            .position(|(want, got)| want != got)
            .unwrap_or(want_body.len().min(got_body.len()));
        failures.push(format!(
            "{label}: body not the decoded bytes: want {} bytes, got {} (first difference at byte {first})",
            want_body.len(),
            got_body.len()
        ));
    }
}

/// Drives every case through `boot` and grades each answer.
fn drive(boot: &mut Boot, runtime: &str, wsgi: bool) -> Vec<String> {
    let mut failures = Vec::new();
    for case in cases() {
        let answer = boot.answer(&case.request);
        grade_case(&mut failures, runtime, &case, (answer.0, &answer.1), wsgi);
    }
    failures
}

/// Fails the test with every recorded mismatch and the boot's output.
fn assert_all(failures: &[String], boot: &Boot) {
    assert!(
        failures.is_empty(),
        "a view was not given its body framing (issue #297):\n{}\n{}",
        failures.join("\n"),
        boot.log()
    );
}

/// Starts a boot of `manifest` with `app` (and any `files`) in a fresh project.
#[cfg(any(feature = "python", feature = "php"))]
fn boot_project(
    tag: &str,
    manifest: &str,
    files: &[(&str, &str)],
    extra: &[(&str, String)],
) -> (Project, Boot) {
    let project = Project::new(tag);
    project.write("Blastfile", manifest);
    for (path, body) in files {
        project.write(path, body);
    }
    let boot = Boot::start(&project, extra);
    (project, boot)
}

#[cfg(feature = "python")]
#[test]
fn a_wsgi_view_sees_the_framing_of_every_body_it_is_forwarded() {
    let Some(python) = python_314() else {
        eprintln!(
            "SKIP a_wsgi_view_sees_the_framing_of_every_body_it_is_forwarded: no CPython 3.14 \
             (uv python install 3.14, or set BLASTIT_TEST_PYTHON_314)"
        );
        return;
    };
    let (_project, mut boot) = boot_project(
        "body-framing-wsgi",
        WSGI_MANIFEST,
        &[("app.py", WSGI_APP)],
        &[("BLASTIT_PYTHON", python.to_string_lossy().into_owned())],
    );
    let failures = drive(&mut boot, "wsgi", true);
    assert_all(&failures, &boot);
}

/// A WSGI view with Django's semantics: it reads exactly `CONTENT_LENGTH` bytes
/// and never to the end of input, so it sees the body only if the length is
/// right. Needs no framework, so it stays in the gate.
#[cfg(feature = "python")]
const STRICT_WSGI_APP: &str = r#"import json


def app(environ, start_response):
    remaining = int(environ.get("CONTENT_LENGTH") or 0)
    stream = environ["wsgi.input"]
    pieces = []
    while remaining > 0:
        piece = stream.read(min(8192, remaining))
        if not piece:
            break
        pieces.append(piece)
        remaining -= len(piece)
    body = b"".join(pieces)
    answer = {
        "content_length": environ.get("CONTENT_LENGTH"),
        "content_type": environ.get("CONTENT_TYPE"),
        "transfer_encoding": environ.get("HTTP_TRANSFER_ENCODING"),
        "input_terminated": environ.get("wsgi.input_terminated"),
        "body_len": len(body),
        "bytes_read": sum(len(piece) for piece in pieces),
        "body": body.decode("latin-1"),
    }
    out = json.dumps(answer).encode("ascii")
    start_response("200 OK", [("Content-Type", "application/json"),
                              ("Content-Length", str(len(out)))])
    return [out]
"#;

#[cfg(feature = "python")]
#[test]
fn a_wsgi_view_that_trusts_content_length_gets_the_decoded_body() {
    let Some(python) = python_314() else {
        eprintln!(
            "SKIP a_wsgi_view_that_trusts_content_length_gets_the_decoded_body: no CPython 3.14"
        );
        return;
    };
    let (_project, mut boot) = boot_project(
        "body-framing-strict",
        WSGI_MANIFEST,
        &[("app.py", STRICT_WSGI_APP)],
        &[("BLASTIT_PYTHON", python.to_string_lossy().into_owned())],
    );
    let failures = drive(&mut boot, "strict-wsgi", true);
    assert_all(&failures, &boot);
}

#[cfg(feature = "python")]
#[test]
fn a_flask_view_reads_exactly_the_decoded_body() {
    let Some(python) = framework_python("flask") else {
        eprintln!(
            "SKIP a_flask_view_reads_exactly_the_decoded_body: no CPython 3.14 with flask \
             (set BLASTIT_TEST_FRAMEWORK_PYTHON to one)"
        );
        return;
    };
    let (_project, mut boot) = boot_project(
        "body-framing-flask",
        FLASK_MANIFEST,
        &[("flask_app.py", FLASK_APP)],
        &[("BLASTIT_PYTHON", python.to_string_lossy().into_owned())],
    );
    let failures = drive(&mut boot, "flask", true);
    assert_all(&failures, &boot);
}

#[cfg(feature = "python")]
#[test]
fn a_django_view_reads_exactly_the_decoded_body() {
    let Some(python) = framework_python("django") else {
        eprintln!(
            "SKIP a_django_view_reads_exactly_the_decoded_body: no CPython 3.14 with django \
             (set BLASTIT_TEST_FRAMEWORK_PYTHON to one)"
        );
        return;
    };
    let (_project, mut boot) = boot_project(
        "body-framing-django",
        DJANGO_MANIFEST,
        &DJANGO_FILES,
        &[("BLASTIT_PYTHON", python.to_string_lossy().into_owned())],
    );
    let failures = drive(&mut boot, "django", true);
    assert_all(&failures, &boot);
}

#[cfg(feature = "php")]
#[test]
fn a_php_view_sees_the_framing_of_every_body_it_is_forwarded() {
    let Some(host) = php_host::host_php() else {
        eprintln!(
            "SKIP a_php_view_sees_the_framing_of_every_body_it_is_forwarded: no NTS libphp + \
             shim (make php-sapi, after installing the php embed package)"
        );
        return;
    };
    let shim_dir = host
        .shim
        .parent()
        .expect("a shim directory")
        .to_string_lossy()
        .into_owned();
    let (_project, mut boot) = boot_project(
        "body-framing-php",
        PHP_MANIFEST,
        &[("public/index.php", PHP_APP)],
        &[
            ("BLASTIT_LIBPHP", host.libphp.to_string_lossy().into_owned()),
            ("BLASTIT_PHP_SHIM_DIR", shim_dir),
        ],
    );
    let failures = drive(&mut boot, "php", false);
    assert_all(&failures, &boot);
}

/// A route with no body policy takes an empty chunked body, and refuses one
/// byte of body with `413` before any view sees the request.
#[cfg(feature = "python")]
#[test]
fn a_route_without_a_body_policy_takes_an_empty_chunked_body_and_refuses_bytes() {
    let Some(python) = python_314() else {
        eprintln!(
            "SKIP a_route_without_a_body_policy_takes_an_empty_chunked_body_and_refuses_bytes: no CPython 3.14"
        );
        return;
    };
    let (_project, mut boot) = boot_project(
        "body-framing-no-policy",
        NO_POLICY_MANIFEST,
        &[("app.py", WSGI_APP)],
        &[("BLASTIT_PYTHON", python.to_string_lossy().into_owned())],
    );
    let (status, body) = boot.answer(&chunked_request(&[]));
    let seen: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    assert_eq!(
        status,
        200,
        "an empty chunked body reaches the view:\n{}",
        boot.log()
    );
    assert_eq!(seen["transfer_encoding"], Value::Null, "{seen}");
    assert_eq!(seen["content_length"], json!("0"), "{seen}");
    assert_eq!(seen["body_len"], json!(0), "{seen}");

    let (status, _) = boot.answer(&chunked_request(&[&b"abc"[..]]));
    assert_eq!(
        status,
        413,
        "a chunked body with bytes on a route with no body policy is refused:\n{}",
        boot.log()
    );
}

/// A `body json` route receives the transcoded body, with its own
/// `Content-Length` and no `Transfer-Encoding`.
#[cfg(feature = "python")]
#[test]
fn a_buffered_json_route_gets_its_own_length_and_no_transfer_encoding() {
    let Some(python) = python_314() else {
        eprintln!(
            "SKIP a_buffered_json_route_gets_its_own_length_and_no_transfer_encoding: no CPython 3.14"
        );
        return;
    };
    let (_project, mut boot) = boot_project(
        "body-framing-json",
        JSON_MANIFEST,
        &[("app.py", WSGI_APP)],
        &[("BLASTIT_PYTHON", python.to_string_lossy().into_owned())],
    );
    let request = {
        let mut bytes = request_head("Transfer-Encoding: chunked\r\n", "application/json");
        bytes.extend_from_slice(b"7\r\n{\"a\":1}\r\n0\r\n\r\n");
        bytes
    };
    let (status, body) = boot.answer(&request);
    let seen: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    assert_eq!(status, 200, "{}", boot.log());
    assert_eq!(seen["transfer_encoding"], Value::Null, "{seen}");
    let transcoded = seen["body_len"].as_u64().unwrap_or_default();
    assert_eq!(
        seen["content_length"],
        json!(transcoded.to_string()),
        "the transcoded length is stated: {seen}"
    );
    let text = seen["body"].as_str().unwrap_or_default();
    assert_eq!(
        serde_json::from_str::<Value>(text).ok(),
        Some(json!({"a": 1})),
        "the buffered body is the decoded JSON: {seen}"
    );
}

/// A request carrying both framings is refused by the front end with `400`, and
/// the view is never invoked. The view appends a line to a marker file each time
/// it runs, so "never invoked" is a count that does not move; a served request
/// first proves the marker works.
#[cfg(feature = "python")]
#[test]
fn a_request_with_both_framings_is_refused_before_any_view() {
    let Some(python) = python_314() else {
        eprintln!("SKIP a_request_with_both_framings_is_refused_before_any_view: no CPython 3.14");
        return;
    };
    let project = Project::new("body-framing-both");
    project.write("Blastfile", WSGI_MANIFEST);
    let marker = project.path("invoked.txt");
    let hook = format!(
        "def app(environ, start_response):\n    with open({}, \"a\") as marker:\n        marker.write(\"invoked\\n\")\n",
        serde_json::to_string(&marker.to_string_lossy()).expect("a path")
    );
    project.write(
        "app.py",
        WSGI_APP.replacen("def app(environ, start_response):\n", &hook, 1),
    );
    let mut boot = Boot::start(
        &project,
        &[("BLASTIT_PYTHON", python.to_string_lossy().into_owned())],
    );
    let invocations = || {
        std::fs::read_to_string(&marker)
            .unwrap_or_default()
            .lines()
            .count()
    };

    let (status, _) = boot.answer(&sized_request(b"ok"));
    assert_eq!(status, 200, "{}", boot.log());
    assert_eq!(invocations(), 1, "the marker records the served request");

    let mut both = request_head(
        "Content-Length: 5\r\nTransfer-Encoding: chunked\r\n",
        OCTETS,
    );
    both.extend_from_slice(b"5\r\nhello\r\n0\r\n\r\n");
    let (status, _) = boot.answer(&both);
    assert_eq!(status, 400, "both framings are refused:\n{}", boot.log());
    assert_eq!(
        invocations(),
        1,
        "the refused request never reached the view:\n{}",
        boot.log()
    );
}
