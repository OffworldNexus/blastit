//! The save-during-load leg (`#580`), shared by `e2e_node_hot_gap.rs` (the vanilla scaffold) and
//! `e2e_node_vite_matrix.rs` (the vanilla app of each supported Vite major).
//!
//! Vite's config holds the first answer to `GET /src/held.js` until a release file exists. By then
//! Vite has read, transformed and analysed the module, so the request is in flight with the module
//! loaded and Vite knows it accepts hot updates. A save made while the answer is held must be
//! reported by Vite's own `update` naming the file (not a `full-reload`), and a fresh `GET` must
//! show the saved text once the hold is released.

use std::fs;
use std::path::Path;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::node_boot::{Boot, READ};
use crate::views::{self, Body, Response};
use crate::vite_hmr::file_name;
use crate::ws_wire::{Msg, Socket};

/// The module whose first transform the Vite config holds.
pub const HELD: &str = "/src/held.js";
/// The module a save edits after its answer, with no hold.
pub const SERVED: &str = "/src/served.js";
/// The longest one save may take to be reported by Vite, and one answer may take to be served
/// (`#580`'s bound).
pub const REPORT_WITHIN: Duration = Duration::from_secs(20);
/// The file the held transform waits for: the leg creates it to release the hold.
const RELEASE: &str = "hold-release";
/// The stderr line the config writes once the hold begins, which the leg waits for.
const HELD_LINE: &str = "e2e-hold: /src/held.js held";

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
pub fn module_text(marker: &str) -> String {
    format!(
        "export const marker = '{marker}'\nif (import.meta.hot) {{\n  import.meta.hot.accept()\n}}\n"
    )
}

/// Writes the hold leg's files into `project`: the config that holds [`HELD`], both modules
/// (`src/` must exist), and no release file from an earlier boot.
pub fn write_hold_files(project: &Path) {
    fs::write(project.join("vite.config.js"), HOLD_CONFIG).expect("the Vite config");
    fs::write(project.join("src/held.js"), module_text("E2E-HELD-0")).expect("held.js");
    fs::write(project.join("src/served.js"), module_text("E2E-SERVED-0")).expect("served.js");
    let _ = fs::remove_file(project.join(RELEASE));
}

/// Whether `text` is Vite's own `update` (not a `full-reload`) naming `file`.
fn is_update_of(text: &str, file: &str) -> bool {
    text.contains("\"type\":\"update\"") && text.contains(file)
}

/// Saves `url` with `text`, then reads the HMR socket until Vite's `update` names it, within
/// [`REPORT_WITHIN`] of the save.
pub fn save_until_updated(boot: &Boot, socket: &mut Socket, url: &str, text: &str, line: &str) {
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

/// Starts `GET url` on its own thread, and returns once the boot logs that the hold began.
pub fn start_held_get(boot: &Boot, url: &str, line: &str) -> JoinHandle<Option<Response>> {
    let port = boot.port;
    let host = format!("127.0.0.1:{port}");
    let wire = views::frame(&host, "GET", url, &[], Body::Empty);
    let held = thread::spawn(move || views::round_trip(port, &wire, READ));
    boot.await_log(HELD_LINE, Duration::from_secs(30), line);
    held
}

/// Releases the hold of [`HELD`] by creating the release file the config waits for.
pub fn release_hold(boot: &Boot) {
    fs::write(boot.project.join(RELEASE), "").expect("the release file");
}
