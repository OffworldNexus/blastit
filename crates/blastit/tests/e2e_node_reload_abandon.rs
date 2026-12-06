#![allow(clippy::unwrap_used, clippy::expect_used)]
// The Node legs drive the `node` view; a build without it has nothing to boot.
#![cfg(feature = "node")]
//! A hot-module save made while an abandoned reload drain runs is announced once,
//! after the abandon (§4.6 step 4, #483), and the view then serves the saved
//! module (`ADR-0018` point 6).
//!
//! The project is the Vite app of `crates/blastit-view-node/tests/fixtures/
//! node-vite` with its entry replaced: `/block` holds its request until the test
//! writes a release marker, so the drain of a reload waits on that view.
//!
//! 1. a Blastfile save starts the reload cycle while `/block` is held;
//! 2. a save of `lib/hot.js`, a module of Vite's graph, lands during the drain:
//!    nothing announces it while the drain runs;
//! 3. the drain is abandoned after its grace, and the one retry starts. The abandon
//!    announces the hot save once, and releasing the held view lets the retry's
//!    replacement boot, which serves the saved module.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The Node boots and project copies (shared with the other Node suites).
#[path = "common/node_boot.rs"]
mod node_boot;
/// The loopback ports every boot takes.
#[path = "common/ports.rs"]
#[allow(dead_code)]
mod ports;
/// The HTTP reader the held request answers through.
#[path = "common/views.rs"]
#[allow(dead_code)]
mod views;

use node_boot::{Boot, node_env, nodes_under_test, prepared_app};

/// The fixture's `Blastfile`, as `hmr.rs` boots it.
const BLASTFILE: &str = "app \"hmr\"\nentrypoint node \"server.mjs\"\n\nview site \"/*\" {}\n";

/// How long one step of the scenario may take, the drain's grace included.
const STEP: Duration = Duration::from_secs(60);

/// `lib/hot.js` for one version: a module of Vite's graph.
fn hot_module(version: usize) -> String {
    format!("export const HOT = 'hot-v{version}';\n")
}

/// The entry: the fixture's `/` and `/pid`, and `/block`, which writes `entered`
/// and then holds its request until `release` exists.
fn entry(entered: &Path, release: &Path) -> String {
    format!(
        r#"// The reload-abandon app: `/block` holds its request until the test releases it.
import {{ HOT }} from './lib/hot.js';
import {{ existsSync, writeFileSync }} from 'node:fs';

const ENTERED = '{entered}';
const RELEASE = '{release}';

export default {{
  fetch: async (req) => {{
    const path = new URL(req.url, 'http://fixture.invalid').pathname;
    if (path === '/pid') {{
      return new Response(String(process.pid));
    }}
    if (path === '/block') {{
      writeFileSync(ENTERED, '');
      while (!existsSync(RELEASE)) {{
        await new Promise((done) => setTimeout(done, 10));
      }}
    }}
    return new Response(HOT, {{ headers: {{ 'content-type': 'text/plain' }} }});
  }},
}};
"#,
        entered = entered.display(),
        release = release.display(),
    )
}

/// A marker file of this test, absent at the start.
fn marker(test: &str, name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("node-abandon-markers")
        .join(test);
    blastit_testkit::fs::create_dirs(&dir).expect("marker directory");
    let file = dir.join(name);
    if file.exists() {
        fs::remove_file(&file).expect("clear a marker of an earlier run");
    }
    file
}

/// Every event the boot has printed so far (`BLASTIT_LOG_FORMAT=json`, on stdout).
fn events(boot: &Boot) -> Vec<serde_json::Value> {
    fs::read_to_string(boot.dir.join("stdout.txt"))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// How many events named `name` say `needle` somewhere in their text.
fn announced(boot: &Boot, name: &str, needle: &str) -> usize {
    events(boot)
        .iter()
        .filter(|event| event["event"] == name && event.to_string().contains(needle))
        .count()
}

/// Polls `check` until it holds, for at most `span`; the panic carries the boot's log.
fn await_until(boot: &Boot, what: &str, span: Duration, check: impl Fn(&Boot) -> bool) {
    let deadline = Instant::now() + span;
    while !check(boot) {
        assert!(
            Instant::now() < deadline,
            "{what} within {span:?}:\n{}",
            boot.log()
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Fails if `name` naming `needle` is announced at all during `span`.
fn stays_unannounced(boot: &Boot, name: &str, needle: &str, span: Duration) {
    let until = Instant::now() + span;
    while Instant::now() < until {
        assert_eq!(
            announced(boot, name, needle),
            0,
            "a save made during the drain was announced while the drain ran:\n{}",
            boot.log()
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// A hot-module save made while an abandoned drain runs is announced once, after
/// the abandon, and the replacement serves it.
#[test]
fn a_hot_module_save_during_an_abandoned_drain_is_announced_once_after_the_abandon() {
    let nodes = nodes_under_test();
    let node = &nodes[0];
    let test = "reload-abandon-hot";
    let entered = marker(test, "entered");
    let release = marker(test, "release");
    let server = entry(&entered, &release);
    let project = prepared_app(
        "node-vite",
        test,
        node,
        BLASTFILE,
        &[("server.mjs", server.as_str())],
    );
    fs::write(project.join("lib/hot.js"), hot_module(1)).expect("reset lib/hot.js");

    let env = node_env(&node.path, &[]);
    let boot = Boot::start_with(&project, test, &env, &[], "/");
    let first = boot.get("/");
    assert_eq!(
        first.body,
        "hot-v1",
        "the entry loads through Vite:\n{}",
        boot.log()
    );

    // A holds the view's drain: the request is never answered before the release.
    let port = boot.port;
    let holder = std::thread::spawn(move || views::request(port, "GET", "/block"));
    await_until(&boot, "start the held request", STEP, |_| entered.exists());

    // Save 1 starts the reload cycle, whose drain waits for the held view.
    fs::write(
        project.join("Blastfile"),
        format!("{BLASTFILE}# the first save\n"),
    )
    .expect("the first save");
    await_until(&boot, "announce the first save", STEP, |boot| {
        announced(boot, "dev.reload", "Blastfile") == 1
    });

    // The hot save lands during the drain: nothing announces it while it runs.
    fs::write(project.join("lib/hot.js"), hot_module(2)).expect("the hot save");
    stays_unannounced(&boot, "dev.reload", "hot.js", Duration::from_secs(2));

    // The drain is abandoned after its grace, and the hot save is announced then.
    await_until(&boot, "abandon the drain", STEP, |boot| {
        announced(boot, "manifest.warning", "kept a view alive") >= 1
    });
    await_until(
        &boot,
        "announce the hot save after the abandon",
        STEP,
        |boot| announced(boot, "dev.reload", "hot.js") >= 1,
    );

    // Release the held view: the retry's drain completes and its replacement serves
    // the saved module.
    fs::write(&release, b"released\n").expect("the release");
    holder.join().expect("the held request's thread");
    await_until(
        &boot,
        "serve the saved module from the retry",
        STEP,
        |boot| {
            boot.try_get("/", Duration::from_secs(5))
                .is_some_and(|reply| reply.status == 200 && reply.body == "hot-v2")
        },
    );

    assert_eq!(
        announced(&boot, "dev.reload", "hot.js"),
        1,
        "the hot save is announced exactly once:\n{}",
        boot.log()
    );
    assert_eq!(
        announced(&boot, "dev.reload", "Blastfile"),
        2,
        "the first save and its one retry, and no third cycle:\n{}",
        boot.log()
    );
}
