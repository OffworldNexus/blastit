#![allow(clippy::unwrap_used, clippy::expect_used)]
// Only a build without the `node` feature has this refusal: it compiles in that build alone.
#![cfg(not(feature = "node"))]
//! `entrypoint vite` in a build without the `node` feature (`#543`): `blastit dev` has no Node
//! view to serve Vite with, so it refuses the Blastfile by name, with exit 1 and one sentence on
//! stderr, before any listener is bound. The project is a complete Vite project (Vite installed,
//! an `index.html` to serve), so the refusal is the build's and not the project's.

use std::path::Path;
use std::process::Stdio;

use blastit_testkit::scratch::Scratch;

/// The loopback ports the refused boot is given.
#[path = "common/ports.rs"]
mod ports;

/// The binary cargo built for this suite.
const BINARY: &str = env!("CARGO_BIN_EXE_blastit");

#[test]
fn entrypoint_vite_is_refused_by_a_build_without_node() {
    let scratch = Scratch::shared(
        Path::new(env!("CARGO_TARGET_TMPDIR")),
        "node-vite",
        "declared-without-node",
    );
    let project = scratch.path();
    blastit_testkit::fs::create_dirs(&project.join("node_modules/vite")).expect("a Vite install");
    std::fs::write(
        project.join("node_modules/vite/package.json"),
        "{\"name\":\"vite\",\"version\":\"7.0.0\"}\n",
    )
    .expect("the Vite manifest");
    std::fs::write(project.join("index.html"), "<p>declared</p>\n").expect("the page");
    std::fs::write(
        project.join("Blastfile"),
        "entrypoint vite\n\nview site \"/*\" {\n}\n",
    )
    .expect("the Blastfile");
    let output = ports::boot_on_free_port(
        |port| {
            std::process::Command::new(BINARY)
                .arg("dev")
                .arg("--port")
                .arg(port.to_string())
                .current_dir(project)
                .env_clear()
                .env("PATH", "/usr/local/bin:/usr/bin:/bin")
                .env("BLASTIT_MEM_HIGH_WATERMARK", "100")
                .stdin(Stdio::null())
                .output()
                .expect("run blastit dev")
        },
        ports::output_lost_the_port,
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains("entrypoint vite: this build has no Node support"),
        "the refusal names the build:\n{stderr}"
    );
    assert!(output.stdout.is_empty(), "nothing is written to stdout");
}
