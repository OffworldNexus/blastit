#![allow(clippy::unwrap_used, clippy::expect_used)]
// The waiting line is about the Node view's boot probe, so a build without Node has none to show.
#![cfg(feature = "node")]
//! The waiting line (`cli-ux.md` §5.6) on the real binary. `blastit dev` on an
//! `entrypoint node` app writes `starting node view` before the probe. On a terminal that
//! can rewrite a line, the probe's answer replaces it with `started node view in …`, and
//! nothing else sits between the two. A pipe, a JSON event stream and `-q` see no line at
//! all, and a `TERM=dumb` terminal keeps the first line and never rewrites it.
//!
//! The Node it runs on is `BLASTIT_NODE`, else the nvm or `PATH` Node the legs use. A host
//! with no Node fails the test by name (the package is `nodejs`); it does not skip.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use blastit_testkit::scratch::Scratch;

#[path = "common/node_boot.rs"]
mod node_boot;
#[path = "common/ports.rs"]
#[allow(dead_code)]
mod ports;
#[path = "common/pty.rs"]
#[allow(dead_code)]
mod pty;
#[path = "common/views.rs"]
#[allow(dead_code)]
mod views;

use node_boot::{BINARY, nodes_under_test, write_project};

/// The most one run may take before it is stopped and the test fails.
const LIMIT: Duration = Duration::from_secs(120);

const BLASTFILE: &str = "entrypoint node \"handler.mjs\"\n\nview page GET \"/*\" {}\n";
const VALID: &str = "export const handler = (req, res) => res.end('ok');\n";

/// The first line, which the probe writes before it waits.
const STARTING: &str = "  starting  node view";
/// The `ready` row. Stage 1 writes it once the listener is bound, which is after the probe,
/// so on one terminal every line the probe wrote comes before it. The banner does not
/// mark the end of the probe: stage 0 prints it before stage 1 starts probing.
const READY: &str = "INFO  ready";

/// One project under `CARGO_TARGET_TMPDIR`, removed when its test passes.
struct Project {
    dir: PathBuf,
    _scratch: Scratch,
}

fn project(name: &str) -> Project {
    let scratch = Scratch::private(
        Path::new(env!("CARGO_TARGET_TMPDIR")),
        "e2e-cli-waiting",
        name,
    );
    let dir = scratch.path().to_path_buf();
    write_project(&dir, BLASTFILE, &[("handler.mjs", VALID)]);
    Project {
        dir,
        _scratch: scratch,
    }
}

/// The Node the boots run on. A host with no Node fails here, by the package to install.
fn node() -> String {
    let present = std::env::var_os("BLASTIT_NODE").is_some()
        || std::env::var_os("PATH")
            .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join("node").is_file()))
        || std::env::var_os("HOME")
            .is_some_and(|home| Path::new(&home).join(".nvm/versions/node").is_dir());
    assert!(
        present,
        "no node on this host: install the `nodejs` package (Node 22 or newer), or set BLASTIT_NODE to one"
    );
    // `nodes_under_test` panics with its own sentence if no Node 22+ answers; the precheck
    // above is what names the package. An empty list is a failure by name, not an index panic.
    nodes_under_test()
        .first()
        .map(|node| node.path.display().to_string())
        .unwrap_or_else(|| {
            panic!("no Node 22 or newer on this host: install the `nodejs` package, or set BLASTIT_NODE")
        })
}

/// The environment every boot here has: the Node, the home directory and the memory
/// budget the other Node legs use, then `extra`.
fn environment(node: &str, extra: &[(&'static str, &str)]) -> Vec<(&'static str, String)> {
    let mut env = vec![
        ("BLASTIT_NODE", node.to_owned()),
        (
            "HOME",
            std::env::var("HOME").unwrap_or_else(|_| "/".to_owned()),
        ),
        ("BLASTIT_MEM_HIGH_WATERMARK", "100".to_owned()),
    ];
    env.extend(
        extra
            .iter()
            .map(|(name, value)| (*name, (*value).to_owned())),
    );
    env
}

/// What one pipe run wrote on each stream, read to the end once it was stopped.
struct Captured {
    stdout: String,
    stderr: String,
}

/// Reads a child's pipe to its end on a thread of its own.
fn drain(mut pipe: impl Read + Send + 'static) -> JoinHandle<String> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = pipe.read_to_end(&mut bytes);
        String::from_utf8_lossy(&bytes).into_owned()
    })
}

/// Whether something on `port` answers an HTTP request. The listener is bound after the
/// probe, so an answer means the probe has finished.
fn answers(port: u16) -> bool {
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut stream) = TcpStream::connect_timeout(&address, Duration::from_millis(200)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    if stream
        .write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .is_err()
    {
        return false;
    }
    let mut head = [0_u8; 9];
    stream.read_exact(&mut head).is_ok() && &head == b"HTTP/1.1 "
}

/// `blastit dev` on `project` with `args` and `env`, on two pipes, until it answers a
/// request. Then it is stopped and both streams are read to their end.
fn dev_on_pipes(project: &Path, args: &[&str], env: &[(&str, String)]) -> Captured {
    let port = ports::free_port();
    let mut command = Command::new(BINARY);
    command
        .arg("dev")
        .arg("--port")
        .arg(port.to_string())
        .args(args)
        .current_dir(project)
        .env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (name, value) in env {
        command.env(name, value);
    }
    let mut child: Child = command.spawn().expect("spawn blastit dev");
    let stdout = drain(child.stdout.take().expect("the stdout pipe"));
    let stderr = drain(child.stderr.take().expect("the stderr pipe"));
    await_answer(&mut child, port);
    let _ = blastit_testkit::child::terminate(&mut child, Duration::from_secs(15));
    Captured {
        stdout: stdout.join().expect("read stdout"),
        stderr: stderr.join().expect("read stderr"),
    }
}

/// Waits until `port` answers. A `blastit dev` that exits first fails the test.
fn await_answer(child: &mut Child, port: u16) {
    let deadline = Instant::now() + LIMIT;
    while !answers(port) {
        if let Some(status) = child.try_wait().expect("poll blastit dev") {
            panic!("blastit dev exited ({status}) before it answered");
        }
        assert!(
            Instant::now() < deadline,
            "blastit dev did not answer within {LIMIT:?}"
        );
        thread::sleep(Duration::from_millis(50));
    }
}

/// What `blastit dev` wrote to a terminal of `TERM` `term`, up to its `ready` row. `NO_COLOR` is
/// set so the line's text is plain; the rewrite does not depend on colour.
fn on_terminal(project: &Path, term: &str) -> String {
    let node = node();
    let port = ports::free_port().to_string();
    let env = environment(&node, &[("TERM", term), ("NO_COLOR", "1")]);
    let borrowed: Vec<(&str, &str)> = env
        .iter()
        .map(|(name, value)| (*name, value.as_str()))
        .collect();
    let bytes = pty::run_until(
        BINARY,
        project,
        &["dev", "--port", &port],
        Some(100),
        &borrowed,
        |seen| String::from_utf8_lossy(seen).contains(READY),
    );
    let text = String::from_utf8_lossy(&bytes).into_owned();
    // Every negative assertion a caller makes is only meaningful once the probe has finished,
    // so a boot that refused before its `ready` row must fail here, not pass there.
    assert!(
        text.contains(READY),
        "the boot never reached its ready row, so the probe's lines are not complete:\n{text:?}"
    );
    text
}

#[test]
fn a_pipe_shows_the_starting_line_once_and_never_the_started_one() {
    let project = project("pipe");
    let node = node();
    let captured = dev_on_pipes(&project.dir, &[], &environment(&node, &[]));
    assert!(
        captured.stdout.contains(READY),
        "the run reached its ready event, after the probe:\n{}",
        captured.stdout
    );
    assert_eq!(
        captured.stderr.matches(STARTING).count(),
        1,
        "the starting line is written once, before the probe:\n{}",
        captured.stderr
    );
    assert!(
        !captured.stderr.contains("started"),
        "a pipe is never rewritten, so no started line:\n{}",
        captured.stderr
    );
}

#[test]
fn json_and_quiet_runs_show_no_waiting_line() {
    let project = project("quiet");
    let node = node();
    let json = dev_on_pipes(
        &project.dir,
        &[],
        &environment(&node, &[("BLASTIT_LOG_FORMAT", "json")]),
    );
    assert!(
        !json.stderr.contains("starting") && !json.stderr.contains("started"),
        "the JSON event stream has no waiting line:\n{}",
        json.stderr
    );
    let quiet = dev_on_pipes(&project.dir, &["-q"], &environment(&node, &[]));
    assert!(
        !quiet.stderr.contains("starting") && !quiet.stderr.contains("started"),
        "-q hides the waiting line:\n{}",
        quiet.stderr
    );
}

#[test]
fn on_a_rewriting_terminal_the_starting_line_becomes_the_started_line_in_place() {
    let project = project("tty");
    let text = on_terminal(&project.dir, "xterm");
    assert_eq!(
        text.matches(STARTING).count(),
        1,
        "the starting line is written once:\n{text:?}"
    );
    let rewrite = format!("{STARTING}\r\n\x1b[1A\x1b[2K\r  started   node view in ");
    assert!(
        text.contains(&rewrite),
        "the started line replaces the starting one, with nothing between them:\n{text:?}"
    );
    let duration = text
        .split(rewrite.as_str())
        .nth(1)
        .and_then(|tail| tail.split("\r\n").next())
        .unwrap_or_default();
    let shaped = duration.starts_with(|c: char| c.is_ascii_digit())
        && (duration.ends_with("ms") || duration.ends_with('s'));
    assert!(
        shaped,
        "the started line ends with a duration such as 850ms or 1.4s, got {duration:?}:\n{text:?}"
    );
    assert_eq!(
        text.matches("started").count(),
        1,
        "exactly one started line:\n{text:?}"
    );
}

#[test]
fn on_a_dumb_terminal_the_starting_line_stands_and_nothing_is_rewritten() {
    let project = project("dumb");
    let text = on_terminal(&project.dir, "dumb");
    assert!(
        text.contains(STARTING),
        "the starting line is still written:\n{text:?}"
    );
    assert!(
        !text.contains("started"),
        "TERM=dumb cannot rewrite, so no started line:\n{text:?}"
    );
    assert!(
        !text.contains("\x1b[1A"),
        "TERM=dumb gets no cursor movement:\n{text:?}"
    );
}
