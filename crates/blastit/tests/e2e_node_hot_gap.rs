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
//! The Vite project is the vanilla scaffold with a test-only plugin in its config (the hold
//! lives in `common/vite_hold.rs`, which `e2e_node_vite_matrix.rs` shares for every Vite major).
//! On each Vite under test the leg asserts:
//!
//! * a save of `/src/held.js` made while that answer is held is reported by Vite's own
//!   `update` naming the file within 20 s, with the HMR socket connected (not `full-reload`);
//! * once the held answer is released, a fresh `GET` of the module shows the saved text;
//! * a save of `/src/served.js` made right after its `GET` answered, with no later request,
//!   is reported the same way and shows the saved text. This is the answer-then-save order,
//!   which the unfixed view already reported in time, so it is a guard and not a red leg.

use std::fs;
use std::path::Path;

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
/// The save-during-load leg's hold and its save loop (shared with `e2e_node_vite_matrix.rs`).
#[path = "common/vite_hold.rs"]
#[allow(dead_code)]
mod vite_hold;
/// The RFC 6455 client the HMR socket is read through.
#[path = "common/ws_wire.rs"]
#[allow(dead_code)]
mod ws_wire;

use node_boot::{Leg, Served, for_each_leg};
use vite_hmr::{await_served, connected_hmr_socket};
use vite_hold::{
    HELD, REPORT_WITHIN, SERVED, module_text, release_hold, save_until_updated, start_held_get,
    write_hold_files,
};

/// The Blastfile the leg writes: one view and no entry, so Vite answers every request.
const BLASTFILE: &str = "view site \"/*\" {\n}\n";

/// Puts the vanilla scaffold, its Blastfile and the hold files into a leg's project before
/// each boot.
fn restore(project: &Path) {
    node_boot::copy_tree(&Path::new(node_boot::APPS).join("vite-vanilla"), project);
    fs::write(project.join("Blastfile"), BLASTFILE).expect("the Blastfile");
    write_hold_files(project);
}

/// A save made while a client module's request is still in flight reaches the page: Vite reports
/// the edit while the request is held, and the next `GET` shows it. Red on a view that reports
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
        await_served(boot, HELD, "E2E-HELD-1", line, REPORT_WITHIN);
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
        await_served(boot, SERVED, "E2E-SERVED-1", line, REPORT_WITHIN);
    });
}
