#![allow(clippy::unwrap_used, clippy::expect_used)]
// The Node legs drive the `node` view; a build without it has nothing to boot.
#![cfg(feature = "node")]
//! `ADR-0018` point 5 through the real `blastit dev`, on Node 22, 24 and 26: an
//! entry with no usable export never reports `READY`, and the boot is refused before
//! the listener binds.
//!
//! Production `blastit` needs the isolation capabilities, so the single-uid
//! simulation is the leg that runs unprivileged. It takes the same Node path as
//! production: the pinned `node` started by descriptor, the bootstrap, and the
//! contained probe view that stage 1 forks before it binds.
//!
//! * a module that exports only `named` exits `1`, names the file and `named`,
//!   binds nothing, and carries no environment value in the refusal;
//! * a top-level write to stdout does not stop a valid entry from booting;
//! * a top-level write of 128 KiB to stderr does not stall the refusal;
//! * `blastit check` starts no view and never loads the module (its top level
//!   writes a marker, and the marker is absent afterwards);
//! * a module exporting `handler` and `default` boots, and `handler` answers.

#[path = "common/node_boot.rs"]
mod node_boot;
#[path = "common/ports.rs"]
mod ports;
#[path = "common/views.rs"]
#[allow(dead_code)]
mod views;

use std::fs;
use std::net::{SocketAddr, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use blastit_testkit::scratch::Scratch;

use node_boot::{BINARY, Boot, NodeUnderTest, nodes_under_test};
use ports::{boot_on_free_port, output_lost_the_port};

const BLASTFILE: &str = "entrypoint node \"server.mjs\"\n\nview page GET \"/*\" {}\n";

/// Set on every boot here; no refusal may repeat it.
const SECRET: &str = "hunter2-do-not-print";

/// How long a refusing boot may take: the probe's own budget is longer.
const REFUSAL_BOUND: Duration = Duration::from_secs(60);

/// How long a loud refusal may take. The probe reads a 128 KiB stderr write as it
/// happens, so the refusal is prompt; the probe's own timeout is 30 s.
const PROMPT: Duration = Duration::from_secs(20);

/// A module that exports only a name the bootstrap does not serve, and records that
/// its top level ran.
const NAMED_ONLY: &str = "import { writeFileSync } from 'node:fs';\n\
writeFileSync('marker', 'loaded');\n\
export const named = 1;\n";

/// The same unusable export, after 128 KiB written to stderr at the top level.
const LOUD_NAMED: &str = "process.stderr.write('x'.repeat(128 * 1024) + '\\n');\n\
export const named = 1;\n";

/// A top-level write to stdout, then a valid `handler`.
const STDOUT_BOOT: &str = "process.stdout.write('boot\\n');\n\
export const handler = { fetch: () => new Response('from handler') };\n";

const BOTH: &str = "export const handler = { fetch: () => new Response('from handler') };\n\
export default { fetch: () => new Response('from default') };\n";

/// A fresh project holding `server.mjs` with `source`, apart from any other test's.
/// The scratch ends the case with the guard: removed on a pass, kept on a panic.
fn project(test: &str, source: &str) -> (Scratch, PathBuf) {
    let scratch = Scratch::shared(
        Path::new(env!("CARGO_TARGET_TMPDIR")),
        "e2e-node-exports",
        test,
    );
    let dir = scratch.path().to_path_buf();
    for (name, body) in [("Blastfile", BLASTFILE), ("server.mjs", source)] {
        let path = dir.join(name);
        fs::write(&path, body).expect("a project file");
        // The pins refuse a group- or other-writable entry (ADR-0018 §4).
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("a file mode");
    }
    (scratch, dir)
}

fn command(project: &Path, node: &NodeUnderTest, args: &[&str]) -> Command {
    let mut command = Command::new(BINARY);
    command
        .args(args)
        .current_dir(project)
        .env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("HOME", std::env::var_os("HOME").unwrap_or_default())
        .env("BLASTIT_NODE", &node.path)
        .env("BLASTIT_MEM_HIGH_WATERMARK", "100")
        .env("BLASTIT_LOG_FORMAT", "json")
        .env("API_TOKEN", SECRET)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

/// Runs `command` until it exits, or stops it after `bound` and says so.
fn run_bounded(mut command: Command, bound: Duration) -> (Output, bool) {
    let mut child = command.spawn().expect("run blastit");
    let deadline = Instant::now() + bound;
    let mut timed_out = false;
    while child.try_wait().expect("poll blastit").is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            timed_out = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    (
        child.wait_with_output().expect("blastit's output"),
        timed_out,
    )
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// The output with the JSON log's escapes undone, so a sentence reads as it was
/// written (`"named"` in the refusal is `\"named\"` in the log).
fn unescaped(output: &Output) -> String {
    text(output).replace("\\\"", "\"")
}

fn listening(port: u16) -> bool {
    TcpStream::connect_timeout(
        &SocketAddr::from(([127, 0, 0, 1], port)),
        Duration::from_millis(200),
    )
    .is_ok()
}

#[test]
fn a_module_with_neither_handler_nor_default_refuses_the_boot_before_binding() {
    for node in nodes_under_test() {
        let (_scratch, dir) = project("named-only", NAMED_ONLY);
        let (output, port, timed_out) = boot_on_free_port(
            |port| {
                let (output, timed_out) = run_bounded(
                    command(&dir, &node, &["dev", "--port", &port.to_string()]),
                    REFUSAL_BOUND,
                );
                (output, port, timed_out)
            },
            |(output, _, _)| output_lost_the_port(output),
        );
        let all = text(&output);
        let plain = unescaped(&output);
        let version = &node.version;
        assert!(
            !timed_out,
            "{version}: the boot served instead of refusing:\n{all}"
        );
        assert_eq!(
            output.status.code(),
            Some(1),
            "{version}: exit code:\n{all}"
        );
        assert!(
            plain.contains("server.mjs") && plain.contains("exports \"named\""),
            "{version}: the refusal names the file and the exports found:\n{all}"
        );
        assert!(
            plain.contains("handler(req, res) or export default { fetch }"),
            "{version}: the refusal names what the entry needs:\n{all}"
        );
        assert!(
            !all.contains("\"ready\"") && !all.contains("INFO  ready"),
            "{version}: a refused boot never announces `ready`:\n{all}"
        );
        assert!(
            !all.contains(SECRET),
            "{version}: the refusal carries an environment value:\n{all}"
        );
        assert!(
            !listening(port),
            "{version}: the refused boot left port {port} open"
        );
    }
}

#[test]
fn a_loud_top_level_write_does_not_stall_the_refusal() {
    for node in nodes_under_test() {
        let (_scratch, dir) = project("loud-named", LOUD_NAMED);
        let (output, port, timed_out, elapsed) = boot_on_free_port(
            |port| {
                let started = Instant::now();
                let (output, timed_out) = run_bounded(
                    command(&dir, &node, &["dev", "--port", &port.to_string()]),
                    REFUSAL_BOUND,
                );
                (output, port, timed_out, started.elapsed())
            },
            |(output, _, _, _)| output_lost_the_port(output),
        );
        let all = text(&output);
        let plain = unescaped(&output);
        let version = &node.version;
        assert!(
            !timed_out,
            "{version}: the refusal waited out the probe:\n{all}"
        );
        assert!(
            elapsed < PROMPT,
            "{version}: the refusal took {elapsed:?}, not the prompt refusal of a drained pipe"
        );
        assert_eq!(
            output.status.code(),
            Some(1),
            "{version}: exit code:\n{all}"
        );
        assert!(
            plain.contains("server.mjs") && plain.contains("exports \"named\""),
            "{version}: the refusal names the file and the export found:\n{all}"
        );
        assert!(
            !listening(port),
            "{version}: the refused boot left port {port} open"
        );
    }
}

#[test]
fn a_top_level_write_to_stdout_does_not_refuse_a_valid_entry() {
    for node in nodes_under_test() {
        let (_scratch, dir) = project("stdout-boot", STDOUT_BOOT);
        let boot = Boot::start(
            &dir,
            &format!("exports-stdout-{}", node.version),
            &[("BLASTIT_NODE", node.path.display().to_string())],
        );
        let response = boot.get("/");
        assert_eq!(response.status, 200, "{}: {}", node.version, boot.log());
        assert_eq!(
            response.body, "from handler",
            "{}: the entry's stdout write does not stop the boot",
            node.version
        );
    }
}

#[test]
fn check_starts_no_view_and_never_loads_the_module() {
    let node = nodes_under_test().remove(0);
    let (_scratch, dir) = project("check-marker", NAMED_ONLY);
    let marker = dir.join("marker");
    let (output, timed_out) = run_bounded(command(&dir, &node, &["check"]), REFUSAL_BOUND);
    assert!(!timed_out, "check did not finish:\n{}", text(&output));
    assert!(
        !marker.exists(),
        "check loaded the module (its top level wrote {}):\n{}",
        marker.display(),
        text(&output)
    );
}

#[test]
fn handler_wins_over_default_and_the_boot_serves() {
    for node in nodes_under_test() {
        let (_scratch, dir) = project("both", BOTH);
        let boot = Boot::start(
            &dir,
            &format!("exports-both-{}", node.version),
            &[("BLASTIT_NODE", node.path.display().to_string())],
        );
        let response = boot.get("/");
        assert_eq!(response.status, 200, "{}: {}", node.version, boot.log());
        assert_eq!(
            response.body, "from handler",
            "{}: `handler` wins over `default`",
            node.version
        );
    }
}
