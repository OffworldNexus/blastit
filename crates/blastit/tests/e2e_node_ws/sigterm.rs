#![allow(clippy::unwrap_used, clippy::expect_used)]
//! `SIGTERM` ends an open websocket with close `1001` before `blastit dev` exits
//! (ADR-0018 point 8), through the real binary over a real TCP socket.
//!
//! The app accepts every upgrade and never speaks, so the only frame the client
//! receives is the drain's close. A browser answers a close with its own close, and
//! the client does the same; the process must then exit `0`. The leg spawns its own
//! `blastit dev`, because the shared `Boot` keeps its child private and this leg
//! needs its process id.
//!
//! No TESTING_PLAN story covers shutdown yet, so this leg maps to ADR-0018 point 8
//! alone.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use crate::mkdir;
use crate::node_boot::{BINARY, NodeUnderTest, nodes_under_test, prepared_app};
use crate::ports::free_port;
use crate::views;
use crate::ws_wire::{Msg, OP_CLOSE, open_accepted};

/// An upgrade handler that accepts and never sends: the drain's close is the only
/// frame the client sees.
const SILENT: &str = r#"import { WebSocketServer } from "ws";

const wss = new WebSocketServer({ noServer: true });

export function upgrade(req, socket, head) {
  wss.handleUpgrade(req, socket, head, () => {});
}

export default function handler(req, res) {
  res.end("alive");
}
"#;

const BLASTFILE: &str =
    "app \"sigterm\"\n\nentrypoint node \"sigterm.mjs\"\n\nview site \"/*\" {}\n";

/// A running `blastit dev` of this leg, killed on drop if it is still up.
struct Dev {
    child: Child,
    port: u16,
    /// Where the boot's stdout and stderr go, for a failure's message.
    logs: PathBuf,
}

impl Dev {
    /// Starts `blastit dev` in `project` on `node`, with the environment the other
    /// legs boot with, and waits until `GET /` answers.
    fn start(node: &NodeUnderTest, project: &Path) -> Self {
        let port = free_port();
        let version = node.version.as_str();
        // Beside the project, not inside it: a log written under the view's root
        // would look like a change to the app.
        let logs = project.with_extension("boot").join(version);
        mkdir::create_private_dirs(&logs).expect("boot log directory");
        let stdout = File::create(logs.join("stdout.txt")).expect("stdout log");
        let stderr = File::create(logs.join("stderr.txt")).expect("stderr log");
        let mut command = Command::new(BINARY);
        command
            .arg("dev")
            .arg("--port")
            .arg(port.to_string())
            .current_dir(project)
            .env_clear()
            .env("PATH", "/usr/local/bin:/usr/bin:/bin")
            .env("HOME", std::env::var_os("HOME").unwrap_or_default())
            .env("BLASTIT_MEM_HIGH_WATERMARK", "100")
            .env("BLASTIT_LOG_FORMAT", "json")
            .env("BLASTIT_NODE", &node.path)
            .stdin(Stdio::null())
            .stdout(stdout)
            .stderr(stderr);
        if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") {
            command.env("XDG_RUNTIME_DIR", runtime);
        }
        let child = command.spawn().expect("spawn blastit dev");
        let mut dev = Self { child, port, logs };
        let deadline = Instant::now() + Duration::from_secs(120);
        while views::request(port, "GET", "/").is_none() {
            if let Ok(Some(status)) = dev.child.try_wait() {
                panic!(
                    "{version}: blastit dev exited ({status}) before serving:\n{}",
                    dev.log()
                );
            }
            assert!(
                Instant::now() < deadline,
                "{version}: blastit dev never answered:\n{}",
                dev.log()
            );
            sleep(Duration::from_millis(200));
        }
        dev
    }

    /// The boot's stdout and stderr, for a failure's message.
    fn log(&self) -> String {
        let read = |name: &str| fs::read_to_string(self.logs.join(name)).unwrap_or_default();
        format!(
            "--- stdout\n{}--- stderr\n{}",
            read("stdout.txt"),
            read("stderr.txt")
        )
    }

    /// `SIGTERM` to the process this leg started: the one the drain runs in.
    fn terminate(&self) {
        let _ = Command::new("kill")
            .arg("-TERM")
            .arg(self.child.id().to_string())
            .status();
    }

    /// Waits, bounded, for the process to exit, and gives back its status.
    fn await_exit(&mut self, within: Duration) -> ExitStatus {
        let deadline = Instant::now() + within;
        loop {
            if let Ok(Some(status)) = self.child.try_wait() {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "blastit dev did not exit within {within:?} of SIGTERM:\n{}",
                self.log()
            );
            sleep(Duration::from_millis(100));
        }
    }
}

impl Drop for Dev {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[test]
fn sigterm_closes_an_open_websocket_1001_before_blastit_dev_exits() {
    let nodes = nodes_under_test();
    let project = prepared_app(
        "node-ws",
        "sigterm",
        &nodes[0],
        BLASTFILE,
        &[("sigterm.mjs", SILENT)],
    );
    for node in &nodes {
        let line = node.version.as_str();
        let mut dev = Dev::start(node, &project);
        let mut socket = open_accepted(dev.port, "/", &[])
            .unwrap_or_else(|err| panic!("{line}: upgrade /: {err}\n{}", dev.log()));
        socket
            .set_read_timeout(Some(Duration::from_secs(15)))
            .unwrap();

        dev.terminate();
        match socket.next() {
            Ok(Msg::Close(1001, _)) => {}
            other => panic!(
                "{line}: after SIGTERM the open socket must close 1001 (going away), got {other:?}\n{}",
                dev.log()
            ),
        }
        // A browser answers a close with its own close, and so does this client.
        socket
            .send(OP_CLOSE, &1001_u16.to_be_bytes())
            .unwrap_or_else(|err| panic!("{line}: answer the close: {err}\n{}", dev.log()));

        let status = dev.await_exit(Duration::from_secs(30));
        assert!(
            status.success(),
            "{line}: blastit dev exits 0 after a drain, got {status}\n{}",
            dev.log()
        );
    }
}
