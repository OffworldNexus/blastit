//! `TESTING_PLAN.md` §4 (`blastit dev`: live reload) and §2 (applications & runtimes), driven
//! through the real binary and the real `node`, with reload **on**: a Node entry that cannot
//! load on its first boot does not end `blastit dev` (#679). The boot announces `ready`, every
//! request for the view answers the refusal page `500` (#675) naming the entry and the error, the
//! process stays up, and a fix save serves the app again.
//!
//! Also here: a Node entry file the manifest names but the project does not have is still a
//! refusal at boot (not the app's own failure), and #676: a working view whose broken save was
//! refused is retired for idleness later, and the next request answers the refusal page, never
//! `503`.

#![allow(clippy::unwrap_used, clippy::expect_used)]
#![cfg(feature = "node")]

use std::fs;
use std::path::PathBuf;

use blastit_testkit::wait;

/// The refusal-page assertions every runtime's first boot shares.
#[path = "common/first_boot.rs"]
mod first_boot;
/// The Node boots and project copies (shared with the other Node suites).
#[path = "common/node_boot.rs"]
mod node_boot;
/// The loopback ports every boot takes.
#[path = "common/ports.rs"]
#[allow(dead_code)]
mod ports;
/// The HTTP reader the boots answer through.
#[path = "common/views.rs"]
#[allow(dead_code)]
mod views;

use first_boot::{assert_html_page, assert_page};
use node_boot::{Boot, dev_refusal, lab, node_env, nodes_under_test, remove_tree, write_project};
use views::Response;

/// The Blastfile of every case: one view, the entry it serves.
const BLASTFILE: &str = "app \"first\"\nentrypoint node \"server.mjs\"\n\nview site \"/*\" {}\n";

/// The entry file every case writes.
const ENTRY: &str = "server.mjs";

/// The body a working entry answers, and the body a fix save puts in its place.
const OLD: &str = "old-body-v1";
const NEW: &str = "new-body-v2";

/// The working entry: `/pid` names the view, every other path answers `BODY`.
const WORKING: &str = r#"export default {
  fetch: async (req) => {
    const path = new URL(req.url, 'http://fixture.invalid').pathname;
    if (path === '/pid') {
      return new Response(String(process.pid));
    }
    return new Response('BODY', { headers: { 'content-type': 'text/plain' } });
  },
};
"#;

/// A syntax error on line 2 (`node --check` names it).
const SYNTAX: &str = "export default {\n  fetch: async (req) => new Response('x' ,\n};\n";

/// An import of a package nobody installed.
const MISSING: &str =
    "import 'nope-missing-pkg';\nexport default { fetch: async () => new Response('x') };\n";

/// A top-level throw on line 3.
const THROW: &str = "export const ok = 1;\n// line 2\nthrow new Error('boom from handler');\n\
                     export default { fetch: async () => new Response('x') };\n";

/// An entry that exports a name and nothing the server can serve.
const NO_EXPORT: &str = "export const named = 1;\n";

/// An entry whose top level waits on the clock for far longer than the load limit a case sets.
const NEVER_LOADS: &str = "await new Promise((resolve) => setTimeout(resolve, 600000));\n\
                           export default { fetch: async () => new Response('x') };\n";

/// The load limit the never-loading case shortens to, in milliseconds.
const LOAD_LIMIT_MS: &str = "1500";

/// The working entry answering `body`.
fn working(body: &str) -> String {
    WORKING.replace("BODY", body)
}

/// Where a case's project lives: under this run's target temp dir, removed when a case reruns.
fn project_dir(tag: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("first-boot")
        .join(tag)
}

/// Waits until the boot's stdout announces `ready`.
fn ready_on_stdout(boot: &Boot) {
    wait::until(wait::PATIENCE, "the boot announces ready", || {
        let text = fs::read_to_string(boot.dir.join("stdout.txt")).unwrap_or_default();
        if text.contains("\"event\":\"ready\"") {
            Ok(())
        } else {
            Err(text)
        }
    });
}

/// Polls `GET path` until an answer `accept` takes arrives, and returns it.
fn await_reply(boot: &Boot, path: &str, accept: impl Fn(&Response) -> bool) -> Response {
    wait::until(
        wait::PATIENCE,
        &format!("GET {path} is answered as expected"),
        || match boot.try_get(path, views::REQUEST_TIMEOUT) {
            Some(reply) if accept(&reply) => Ok(reply),
            other => Err(format!(
                "last answer: {:?}\n{}",
                other.map(|reply| reply.status),
                boot.log()
            )),
        },
    )
}

/// The boot is still running: it did not end on its broken first boot.
fn assert_alive(boot: &mut Boot) {
    assert!(
        boot.child.try_wait().expect("the boot's state").is_none(),
        "the boot exited on a broken first boot:\n{}",
        boot.log()
    );
}

/// One broken first boot on each Node under test: the boot stays up, `/` answers the refusal
/// page naming each of `names`, the HTML form names the entry, and a fix save is served.
fn node_first_boot_serves_the_page(tag: &str, broken: &str, names: &[&str]) {
    for node in nodes_under_test() {
        let boot_tag = format!("first-boot-{tag}-{}", node.version);
        let dir = project_dir(&boot_tag);
        remove_tree(&dir);
        write_project(&dir, BLASTFILE, &[(ENTRY, broken)]);
        let env = node_env(&node.path, &[]);
        let mut boot = Boot::start_with(&dir, &boot_tag, &env, &[], "/");
        ready_on_stdout(&boot);

        let reply = await_reply(&boot, "/", |reply| reply.status == 500);
        assert_page(&reply, names);
        assert_html_page(
            &boot.request("GET", "/", &[("Accept", "text/html")], None),
            ENTRY,
        );
        assert_alive(&mut boot);

        fs::write(dir.join(ENTRY), working(NEW)).expect("the fix save");
        await_reply(&boot, "/", |reply| reply.status == 200 && reply.body == NEW);
    }
}

/// A syntax error on the entry's first boot: the page names the `SyntaxError` and its line.
#[test]
fn a_node_entry_with_a_syntax_error_serves_the_refusal_page_on_its_first_boot() {
    node_first_boot_serves_the_page("syntax", SYNTAX, &["SyntaxError", "server.mjs:"]);
}

/// An import of a missing package on the first boot: the page names the package and the file.
#[test]
fn a_node_entry_that_imports_a_missing_package_serves_the_page_on_its_first_boot() {
    node_first_boot_serves_the_page(
        "missing",
        MISSING,
        &["Cannot find package 'nope-missing-pkg'", "server.mjs"],
    );
}

/// A top-level throw on the first boot: the page names the error and the line of the throw.
#[test]
fn a_node_entry_that_throws_at_top_level_serves_the_page_on_its_first_boot() {
    node_first_boot_serves_the_page(
        "throw",
        THROW,
        &["Error: boom from handler", "server.mjs:3"],
    );
}

/// An entry with no usable export on the first boot: the page names the file and the exports
/// the entry has.
#[test]
fn a_node_entry_without_a_usable_export_serves_the_page_on_its_first_boot() {
    node_first_boot_serves_the_page("no-export", NO_EXPORT, &["server.mjs", "exports \"named\""]);
}

/// An entry that does not finish loading inside the load limit, on its first boot with reload on:
/// the boot stays up, and every request answers the refusal page, which says the app did not
/// finish loading (#679). The probe's clock is the one limit, shortened through the lab budgets.
#[test]
fn a_node_entry_that_never_finishes_loading_serves_the_page_on_its_first_boot() {
    for node in nodes_under_test() {
        let tag = format!("first-boot-never-loads-{}", node.version);
        let dir = project_dir(&tag);
        remove_tree(&dir);
        write_project(&dir, BLASTFILE, &[(ENTRY, NEVER_LOADS)]);
        let budgets = lab::Forwarded::from_pairs(&[(lab::PROBE_TIMEOUT_MS, LOAD_LIMIT_MS)]);
        let env = node_env(&node.path, &[]);
        let mut boot = Boot::start_budgeted(&dir, &tag, &budgets, &env, "/");

        let reply = await_reply(&boot, "/", |reply| reply.status == 500);
        assert_page(
            &reply,
            &["did not finish loading", "BLASTIT_PROBE_TIMEOUT_MS"],
        );
        assert_alive(&mut boot);
    }
}

/// A manifest that names a Node entry the project does not have is not the app's failure: the
/// boot is refused at boot, non-zero, never `ready`, and the refusal names the file.
#[test]
fn a_node_entry_file_the_manifest_names_but_the_project_lacks_still_refuses_the_boot() {
    let node = nodes_under_test().remove(0);
    let dir = project_dir("missing-entry-file");
    remove_tree(&dir);
    write_project(&dir, BLASTFILE, &[]);
    let env = node_env(&node.path, &[("BLASTIT_LOG_FORMAT", "json")]);
    let output = dev_refusal(&dir, &lab::Forwarded::from_pairs(&[]), &env, wait::PATIENCE);
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.status.code().is_some_and(|code| code != 0),
        "a missing entry file refuses the boot with a non-zero exit:\n{text}"
    );
    assert!(
        !text.contains("\"event\":\"ready\"") && !text.contains("INFO  ready"),
        "a refused boot is never ready:\n{text}"
    );
    assert!(
        text.contains(ENTRY),
        "the refusal names the missing entry file:\n{text}"
    );
}

/// The `pid` of the view, which the working entry reports on `GET /pid`.
fn pid_of(boot: &Boot) -> u32 {
    boot.get("/pid")
        .body
        .trim()
        .parse()
        .expect("GET /pid answers the view's pid")
}

/// Whether the boot retired process `pid` for idleness.
fn retired_idle(boot: &Boot, pid: u32) -> bool {
    let text = fs::read_to_string(boot.dir.join("stdout.txt")).unwrap_or_default();
    text.lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .any(|event| {
            event["event"] == "process.retired"
                && event["pid"].as_u64() == Some(u64::from(pid))
                && event["reason"] == "idle"
        })
}

/// #676: a working view, a broken save refused, then the view retired for idleness. The next
/// requests answer the refusal page `500` at once: never `503`, and the view is not respawned on
/// the broken entry.
#[test]
fn a_node_view_retired_after_a_refused_save_is_answered_the_refusal_page_not_503() {
    for node in nodes_under_test() {
        let tag = format!("retired-after-refusal-{}", node.version);
        let dir = project_dir(&tag);
        remove_tree(&dir);
        write_project(&dir, BLASTFILE, &[(ENTRY, working(OLD).as_str())]);
        // The shortest idle limit the boot takes: a view idle for a second is retired.
        let env = node_env(&node.path, &[("BLASTIT_VIEW_IDLE_TIMEOUT", "1s")]);
        let boot = Boot::start_with(&dir, &tag, &env, &[], "/");
        await_reply(&boot, "/", |reply| reply.status == 200 && reply.body == OLD);
        let old_pid = pid_of(&boot);

        fs::write(dir.join(ENTRY), SYNTAX).expect("the broken save");
        let refusal = await_reply(&boot, "/", |reply| reply.status == 500);
        assert_page(&refusal, &["SyntaxError", "server.mjs:"]);

        wait::until(
            wait::PATIENCE,
            "the working view is retired for idleness",
            || {
                if retired_idle(&boot, old_pid) {
                    Ok(())
                } else {
                    Err(boot.log())
                }
            },
        );

        // Every request after the retire is the page, not a `503` and not a respawn.
        for _ in 0..3 {
            let reply = boot.get("/");
            assert_page(&reply, &["SyntaxError", "server.mjs:"]);
        }
    }
}
