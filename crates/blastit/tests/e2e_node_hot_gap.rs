#![allow(clippy::unwrap_used, clippy::expect_used)]
// The hot-reload gap drives the `node` view under `blastit dev`; a build without it has none.
#![cfg(feature = "node")]
//! Story: `TESTING_PLAN.md` §4 (Local Development), "Hot reload": "Editing a component or
//! page updates the open browser page without a restart." This leg covers a save that is
//! made while the page's client modules are still loading.
//!
//! Vite reads a module, then transforms it, and the view tells the supervisor which files
//! the module graph holds only once the request that loaded them has finished. A save of a
//! module read during a request that is still in flight, or of one served just before the
//! supervisor heard of it, is then never watched: no notice reaches Vite, and the page keeps
//! the old module (`ADR-0018` point 6).
//!
//! The Vite project is the vanilla scaffold with a test-only plugin in its config. The plugin
//! holds the answer to the first `GET` of `/src/held.js` until a release file exists, after
//! Vite has read, transformed and analysed the module: the request is in flight with the
//! module loaded, and Vite knows it accepts hot updates. On each Vite under test the leg asserts:
//!
//! * a save of `/src/held.js` made while that answer is held is reported by Vite's own
//!   `update` naming the file within 20 s, with the HMR socket connected (not `full-reload`);
//! * once the held answer is released, a fresh `GET` of the module shows the saved text;
//! * a save of `/src/served.js` made right after its `GET` answered, with no later request,
//!   is reported the same way and shows the saved text. This is the answer-then-save order,
//!   which the unfixed view already reported in time, so it is a guard and not a red leg.

use std::fs;
use std::path::Path;
use std::thread::{self, JoinHandle, sleep};
use std::time::{Duration, Instant};

/// The Node boots and project copies (shared with the other Node legs).
#[path = "common/node_boot.rs"]
mod node_boot;
/// The loopback ports every boot here takes.
#[path = "common/ports.rs"]
#[allow(dead_code)]
mod ports;
/// The HTTP reader the boot's answers are parsed by.
#[path = "common/views.rs"]
#[allow(dead_code)]
mod views;
/// Vite's HMR socket, as a browser reads it.
#[path = "common/vite_hmr.rs"]
#[allow(dead_code)]
mod vite_hmr;
/// The RFC 6455 client the HMR socket is read through.
#[path = "common/ws_wire.rs"]
#[allow(dead_code)]
mod ws_wire;

use node_boot::{Boot, Leg, Served, for_each_leg};
use views::{Body, Response};
use vite_hmr::connected_hmr_socket;
use ws_wire::Msg;

/// The Blastfile the leg writes: one view and no entry, so Vite answers every request.
const BLASTFILE: &str = "view site \"/*\" {\n}\n";
/// The module whose first transform the Vite config holds.
const HELD: &str = "/src/held.js";
/// The module a save edits after its answer, with no hold.
const SERVED: &str = "/src/served.js";
/// The file the held transform waits for: the leg creates it to release the hold.
const RELEASE: &str = "hold-release";
/// The stderr line the config writes once the hold begins, which the leg waits for.
const HELD_LINE: &str = "e2e-hold: /src/held.js held";
/// The longest one save may take to be reported by Vite (`#580`'s bound).
const REPORT_WITHIN: Duration = Duration::from_secs(20);

/// The Vite config the leg writes: a plugin that holds the answer to the first `GET` of
/// [`HELD`] until the [`RELEASE`] file exists. Vite has read, transformed and analysed the
/// module by then (its `import.meta.hot` is known), so the request is in flight with the
/// module loaded. The hold is asynchronous, so the event loop, and the view's supervisor
/// notices with it, keeps running while the answer waits.
const HOLD_CONFIG: &str = r#"import { existsSync } from 'node:fs'
import { join } from 'node:path'

let held = false

export default {
  plugins: [
    {
      name: 'hold-held-module',
      configureServer(server) {
        server.middlewares.use((req, res, next) => {
          if (held || !req.url || !req.url.startsWith('/src/held.js')) return next()
          held = true
          const end = res.end
          res.end = function (...args) {
            process.stderr.write('e2e-hold: /src/held.js held\n')
            const release = join(process.cwd(), 'hold-release')
            const go = () => {
              if (!existsSync(release)) return setTimeout(go, 50)
              res.end = end
              process.stderr.write('e2e-hold: /src/held.js released\n')
              res.end(...args)
            }
            go()
            return this
          }
          next()
        })
      },
    },
  ],
}
"#;

/// A self-accepting module whose text carries `marker`, so a save of it is an HMR `update`
/// (not a `full-reload`) and a fresh `GET` shows the marker.
fn module_text(marker: &str) -> String {
    format!(
        "export const marker = '{marker}'\nif (import.meta.hot) {{\n  import.meta.hot.accept()\n}}\n"
    )
}

/// Puts the vanilla scaffold, its Blastfile, the hold config and both modules into a leg's
/// project before each boot, and removes a release file a previous boot left.
fn restore(project: &Path) {
    node_boot::copy_tree(&Path::new(node_boot::APPS).join("vite-vanilla"), project);
    fs::write(project.join("Blastfile"), BLASTFILE).expect("the Blastfile");
    fs::write(project.join("vite.config.js"), HOLD_CONFIG).expect("the Vite config");
    fs::write(project.join("src/held.js"), module_text("E2E-HELD-0")).expect("held.js");
    fs::write(project.join("src/served.js"), module_text("E2E-SERVED-0")).expect("served.js");
    let _ = fs::remove_file(project.join(RELEASE));
}

/// The test's file name of a module URL, as Vite's `update` names it.
fn file_name(url: &str) -> &str {
    url.rsplit('/').next().expect("a module URL")
}

/// Whether `text` is Vite's own `update` (not a `full-reload`) naming `file`.
fn is_update_of(text: &str, file: &str) -> bool {
    text.contains("\"type\":\"update\"") && text.contains(file)
}

/// Saves `url` with `text`, then reads the HMR socket until Vite's `update` names it, within
/// [`REPORT_WITHIN`] of the save.
fn save_until_updated(
    boot: &Boot,
    socket: &mut ws_wire::Socket,
    url: &str,
    text: &str,
    line: &str,
) {
    fs::write(boot.project.join(&url[1..]), text).expect("save the module");
    let saved = Instant::now();
    let file = file_name(url);
    // Every text message the socket sent after the save, for a failure's message.
    let mut heard: Vec<String> = Vec::new();
    loop {
        match socket.next_answering() {
            Ok(Msg::Text(reply)) if is_update_of(&reply, file) => return,
            Ok(Msg::Text(reply)) => heard.push(reply.to_string()),
            Ok(other) => panic!("{line}: the HMR socket sent {other:?}\n{}", boot.log()),
            Err(err) if err.is_timeout() => {}
            Err(err) => panic!("{line}: the HMR socket: {err}\n{}", boot.log()),
        }
        assert!(
            saved.elapsed() < REPORT_WITHIN,
            "{line}: no `update` naming {file} within {REPORT_WITHIN:?} of the save of {url}; \
             the socket sent {heard:?}:\n{}",
            boot.log()
        );
    }
}

/// Polls `GET url` until it answers `200` with `marker` in its body, within [`REPORT_WITHIN`].
fn await_served(boot: &Boot, url: &str, marker: &str, line: &str) {
    let deadline = Instant::now() + REPORT_WITHIN;
    loop {
        let reply = boot.get(url);
        if reply.status == 200 && reply.body.contains(marker) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{line}: GET {url} never served {marker} within {REPORT_WITHIN:?}:\n{}",
            boot.log()
        );
        sleep(Duration::from_millis(200));
    }
}

/// Starts `GET url` on its own thread, and returns once the boot logs that the hold began.
fn start_held_get(boot: &Boot, url: &str, line: &str) -> JoinHandle<Option<Response>> {
    let port = boot.port;
    let host = format!("127.0.0.1:{port}");
    let wire = views::frame(&host, "GET", url, &[], Body::Empty);
    let held = thread::spawn(move || views::round_trip(port, &wire, node_boot::READ));
    boot.await_log(HELD_LINE, Duration::from_secs(30), line);
    held
}

/// Releases the hold of [`HELD`] by creating the release file the config waits for.
fn release_hold(boot: &Boot) {
    fs::write(boot.project.join(RELEASE), "").expect("the release file");
}

/// A save of a module the page's request is still loading reaches the page: Vite reports the
/// edit while the request is held, and the next `GET` shows it. Red on a view that reports
/// the module graph only when a request finishes (`#580`).
#[test]
fn a_save_while_a_client_module_request_is_in_flight_reaches_the_page() {
    let leg = Leg {
        app: "vite-vanilla",
        test: "hot-gap-in-flight",
        served: Served::FromSource,
        env: &[],
        serve: None,
    };
    for_each_leg(&leg, restore, |boot, line| {
        let mut socket = connected_hmr_socket(boot, line);
        let held = start_held_get(boot, HELD, line);
        save_until_updated(boot, &mut socket, HELD, &module_text("E2E-HELD-1"), line);
        release_hold(boot);
        let answer = held
            .join()
            .expect("the held request thread")
            .unwrap_or_else(|| {
                panic!(
                    "{line}: the held GET {HELD} never answered:\n{}",
                    boot.log()
                )
            });
        assert_eq!(
            answer.status,
            200,
            "{line}: the held GET {HELD}:\n{}",
            boot.log()
        );
        await_served(boot, HELD, "E2E-HELD-1", line);
    });
}

/// A save made right after a module's `GET` answered, with no request after it, reaches the
/// page. A guard for the second window of `#580`: the answer is written after its report,
/// so this passes on the unfixed view as well, and it pins that order.
#[test]
fn a_save_right_after_a_module_answer_reaches_the_page_with_no_later_request() {
    let leg = Leg {
        app: "vite-vanilla",
        test: "hot-gap-after-answer",
        served: Served::FromSource,
        env: &[],
        serve: None,
    };
    for_each_leg(&leg, restore, |boot, line| {
        let mut socket = connected_hmr_socket(boot, line);
        let answer = boot.get(SERVED);
        assert_eq!(answer.status, 200, "{line}: GET {SERVED}:\n{}", boot.log());
        save_until_updated(
            boot,
            &mut socket,
            SERVED,
            &module_text("E2E-SERVED-1"),
            line,
        );
        await_served(boot, SERVED, "E2E-SERVED-1", line);
    });
}
