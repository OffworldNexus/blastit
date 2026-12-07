#![allow(clippy::unwrap_used, clippy::expect_used)]
// The Node legs drive the `node` view; a build without it has nothing to boot.
#![cfg(feature = "node")]
//! `ADR-0018` through the real `blastit` binary, on Node 22, 24 and 26.
//!
//! Each leg boots `blastit dev` (the single-uid simulation of production, below) on
//! one of the three apps in `e2e/apps/node/` (SvelteKit is the official scaffold plus its
//! overlay) and talks to it over a real loopback socket. Production
//! `blastit` needs root (`e2e_node_refusals.rs` and `common/deployment.rs` say
//! why), so the single-uid simulation is the leg that runs unprivileged here; it
//! takes the same Node path as production (the pinned `node`, the bootstrap, the
//! `view.chan` frames, the facades), and skips only the prebuilt freshness check.
//!
//! What the legs prove:
//!
//! * `F1`: a view starts in the project root (`process.cwd()`).
//! * `F2`: the React Router handler answers `GET /` with `200`.
//! * `F5`: an `adapter-node` form POST passes SvelteKit's CSRF origin check, and a
//!   foreign `Origin` is refused, so the check is the one that runs.
//! * `F6`: a POST body reaches `adapter-node` and Hono whole, with a
//!   `Content-Length` and with a chunked request; a 2 MiB response streams.
//! * the denied paths: a traversal spelling is not served a file, a throwing
//!   handler is a `500` with no detail, and no `BLASTIT_*`/`NODE_*` name reaches
//!   the application.
//!
//! The apps are built into `CARGO_TARGET_TMPDIR` (`npm ci`, then `npm run build`
//! where the app has one), so the checkout is never written to. The Node the legs
//! run on is `BLASTIT_NODE` when set, otherwise the three `~/.nvm` lines (22, 24
//! and 26), otherwise `node` on `PATH`; a host with none of these fails the legs,
//! naming the fix (see `common/node_boot.rs`). The native shim is `make node-shim`,
//! which `make rs-test` builds first.

use std::fs;

/// The Node boots, and the apps they boot (shared with `e2e_node_dev.rs`).
#[path = "common/node_boot.rs"]
mod node_boot;
/// The loopback ports every boot here takes.
#[path = "common/ports.rs"]
mod ports;
/// The HTTP reader every Node leg answers through.
#[path = "common/views.rs"]
#[allow(dead_code)]
mod views;

use node_boot::{Boot, Leg, Served, for_each_leg};

/// Runs `body` against a boot of `app` on each Node under test. The test's name (its
/// libtest thread) names its copy of the app, so no two tests share a build.
fn for_each_node(app: &str, body: impl Fn(&Boot, &str)) {
    let test = std::thread::current().name().unwrap_or("node").to_owned();
    let leg = Leg {
        app,
        test: &test,
        served: Served::Built,
        env: &[],
        serve: None,
    };
    for_each_leg(&leg, |_| {}, body);
}

#[test]
fn hono_serves_get_post_and_a_streamed_response_on_every_node_line() {
    for_each_node("hono", |boot, line| {
        let hello = boot.get("/hello");
        assert_eq!(hello.status, 200, "{line}: {}", boot.log());
        assert_eq!(hello.body, "hello from hono", "{line}");

        let echo = boot.request(
            "POST",
            "/echo",
            &[("Content-Type", "text/plain")],
            Some(b"ping"),
        );
        assert_eq!(echo.status, 200, "{line}: {}", boot.log());
        assert_eq!(
            echo.body, "echo:ping",
            "{line}: the POST body arrived whole"
        );

        let chunked = boot.request(
            "POST",
            "/echo",
            &[
                ("Content-Type", "text/plain"),
                ("Transfer-Encoding", "chunked"),
            ],
            Some(b"ping"),
        );
        assert_eq!(
            chunked.body, "echo:ping",
            "{line}: a chunked POST body arrived whole"
        );

        let big = boot.get("/big");
        assert_eq!(big.status, 200, "{line}");
        assert_eq!(
            big.body.len(),
            2 * 1024 * 1024,
            "{line}: the stream completed"
        );
        assert!(
            big.body.bytes().all(|byte| byte == b'a'),
            "{line}: every byte arrived"
        );
    });
}

#[test]
fn hono_runs_in_the_project_root_and_sees_no_blastit_or_node_variable() {
    for_each_node("hono", |boot, line| {
        let cwd = boot.get("/cwd");
        assert_eq!(cwd.status, 200, "{line}");
        let expected = fs::canonicalize(&boot.project).expect("the app directory");
        assert_eq!(
            fs::canonicalize(cwd.body.trim()).expect("the reported cwd"),
            expected,
            "{line}: ADR-0018 F1: a view starts in the project root"
        );

        let env = boot.get("/env");
        assert_eq!(
            env.body, "[]",
            "{line}: no BLASTIT_* or NODE_* name reaches the app"
        );
    });
}

#[test]
fn hono_denies_traversal_and_hides_a_throwing_handlers_detail() {
    for_each_node("hono", |boot, line| {
        for path in [
            "/..%2f..%2fetc%2fpasswd",
            "/%2e%2e/%2e%2e/etc/passwd",
            "/..%2fpackage.json",
        ] {
            let reply = boot.get(path);
            assert_ne!(
                reply.status, 200,
                "{line}: {path} is not a file the view serves"
            );
            assert!(
                !reply.body.contains("root:"),
                "{line}: no file content for {path}"
            );
            assert!(
                !reply.body.contains("\"name\""),
                "{line}: no package.json for {path}"
            );
        }

        let boom = boot.get("/boom");
        assert_eq!(boom.status, 500, "{line}: a throwing handler is a 500");
        assert!(
            !boom.body.contains("internal detail"),
            "{line}: the error text never reaches the client"
        );
    });
}

#[test]
fn sveltekit_adapter_node_form_post_passes_the_csrf_origin_check() {
    // The production-shaped SvelteKit project: the official scaffold (`adapter-node`) with
    // its routes overlaid, built, and the built adapter handler with no `vite.config.*`
    // beside it, so `bind` picks `NodeMode::Serve` and the view answers
    // from the built file, as `blastit` does (the leg's `serve` line). The assertions
    // are about SvelteKit's production form-origin check, which SvelteKit's own dev
    // server does not enforce (`dev` mirrors `npm run dev` there).
    let test = std::thread::current().name().unwrap_or("node").to_owned();
    let leg = Leg {
        app: "sveltekit",
        test: &test,
        served: Served::Built,
        env: &[],
        serve: Some("serving the handler export"),
    };
    for_each_leg(
        &leg,
        |_| {},
        |boot, line| {
            let hello = boot.get("/hello");
            assert_eq!(hello.status, 200, "{line}: {}", boot.log());
            assert_eq!(hello.body, "hello from sveltekit", "{line}");

            let echo = boot.request(
                "POST",
                "/echo",
                // `text/plain` is a form content type, so SvelteKit's CSRF check applies to
                // it too; JSON is not, and this leg is about the body reaching the adapter.
                &[("Content-Type", "application/json")],
                Some(b"ping"),
            );
            assert_eq!(echo.body, "echo:ping", "{line}: the adapter reads the body");

            // F6: a chunked request body is de-chunked by `http` and reaches the adapter whole.
            let chunked = boot.request(
                "POST",
                "/echo",
                &[
                    ("Content-Type", "application/json"),
                    ("Transfer-Encoding", "chunked"),
                ],
                Some(b"ping"),
            );
            assert_eq!(
                chunked.body, "echo:ping",
                "{line}: F6: a chunked POST body arrives"
            );

            let origin = boot.origin();
            let form = boot.request(
                "POST",
                "/form",
                &[
                    ("Content-Type", "application/x-www-form-urlencoded"),
                    ("Origin", &origin),
                ],
                Some(b"name=grace"),
            );
            assert_eq!(
                form.status,
                200,
                "{line}: the same-origin form passes: {}",
                boot.log()
            );
            // The action's result is serialised by SvelteKit (not necessarily as HTML), so
            // the submitted value is what proves the action ran on the posted body.
            assert!(
                form.body.contains("grace"),
                "{line}: the action ran: {}",
                form.body
            );

            let foreign = boot.request(
                "POST",
                "/form",
                &[
                    ("Content-Type", "application/x-www-form-urlencoded"),
                    ("Origin", "https://evil.example"),
                ],
                Some(b"name=grace"),
            );
            assert_eq!(
                foreign.status, 403,
                "{line}: SvelteKit's CSRF check still runs"
            );
        },
    );
}

#[test]
fn react_router_answers_get_root_with_200() {
    for_each_node("react-router", |boot, line| {
        let root = boot.get("/");
        assert_eq!(root.status, 200, "{line}: F2: {}", boot.log());
        assert!(root.body.contains("<html"), "{line}: a page is rendered");
    });
}
