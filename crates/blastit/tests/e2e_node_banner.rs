#![allow(clippy::unwrap_used, clippy::expect_used)]
// The Node legs drive the `node` view; a build without it has nothing to boot.
#![cfg(feature = "node")]
//! The boot banner of a Node view with no method list, through the real
//! `blastit dev` on Node 22, 24 and 26 (`ADR-0018`).
//!
//! The banner is the manifest's, not the runtime's: a `view` with no method list
//! answers every method (`TESTING_PLAN.md` §4; the method rule in
//! `docs/design/blastfile-dsl.md`), and its row must say so in words, the same
//! line the Python and PHP boots print for the same Blastfile (`e2e_dev.rs`). A `*`
//! is a glob to a newcomer, so it is not the answer.

#[path = "common/banner.rs"]
mod banner;
#[path = "common/node_boot.rs"]
mod node_boot;
#[path = "common/ports.rs"]
mod ports;
#[path = "common/views.rs"]
#[allow(dead_code)]
mod views;

use std::fs;
use std::path::PathBuf;

use node_boot::{Boot, BootSpec, nodes_under_test};

/// One app, one view with no method list, on the Node entry.
const BLASTFILE: &str =
    "app \"hello\"\n\nentrypoint node \"handler.mjs\"\n\nview hello \"/hello/*\" {}\n";

/// The default export `blastit dev` serves: a handler that answers every path.
const HANDLER: &str = "export default {\n  fetch: () => new Response(\"hello\", { headers: { \"content-type\": \"text/plain\" } }),\n};\n";

/// §4: a Node view with no method list answers every method, and the boot banner
/// says so in words, on every Node under test.
#[test]
fn the_banner_says_any_method_for_a_view_with_no_method_on_node() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("node-banner-any-method");
    blastit_testkit::fs::create_dirs(&dir).expect("the banner project");
    fs::write(dir.join("Blastfile"), BLASTFILE).expect("the Blastfile");
    fs::write(dir.join("handler.mjs"), HANDLER).expect("the handler");
    // The harness boots with JSON logs, which carry no banner: the banner is the
    // pretty stream's, so the leg asks for it (the caller's `env` wins).
    let spec = BootSpec {
        tag: "banner-any-method",
        env: &[("BLASTIT_LOG_FORMAT", "pretty")],
        args: &[],
        ready: "/hello/x",
    };
    Boot::on_each_node(
        &nodes_under_test(),
        &dir,
        &spec,
        |_| {},
        |boot, node| banner::assert_any_method_row(&boot.log(), &node.version),
    );
}
