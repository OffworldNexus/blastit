//! Vite's HMR socket as a browser reads it, for the Vite legs: the `vite-hmr` upgrade,
//! Vite's `connected` greeting, and a real save of one source file that is repeated
//! until Vite reports that file (its own `update` or `full-reload` message naming it).
//! After that a fresh `GET` shows the saved text. `e2e_node_vite.rs` and
//! `e2e_node_hmr_frameworks.rs` share it, on every Node under test.

use std::fs;
use std::path::Path;
use std::thread::sleep;
use std::time::{Duration, Instant};

use crate::node_boot::Boot;
use crate::ws_wire::{Msg, Socket, upgrade};

/// How long one save may take to be reported before it is saved again. Vite's report
/// can trail a save by seconds on a loaded host.
pub const WAIT_PER_SAVE: Duration = Duration::from_secs(15);
/// How long one leg may wait for its edit to be reported and served, saves included.
pub const DEADLINE: Duration = Duration::from_secs(120);
/// The read limit of one poll of the HMR socket.
const READ: Duration = Duration::from_millis(500);

/// Opens Vite's HMR socket on `/` and consumes its `connected` greeting.
pub fn connected_hmr_socket(boot: &Boot, line: &str) -> Socket {
    let (answer, socket) = upgrade(boot.port, "/", &[("Sec-WebSocket-Protocol", "vite-hmr")])
        .unwrap_or_else(|err| panic!("{line}: the HMR upgrade: {err}\n{}", boot.log()));
    assert_eq!(
        answer.status,
        101,
        "{line}: the HMR upgrade: {}\n{}",
        answer.head,
        boot.log()
    );
    assert!(
        answer.head.contains("Sec-WebSocket-Protocol: vite-hmr"),
        "{line}: the 101 names the subprotocol:\n{}",
        answer.head
    );
    let mut socket = socket.expect("a 101 carries the socket");
    match socket.next() {
        Ok(Msg::Text(text)) => assert!(
            text.contains("\"connected\""),
            "{line}: Vite greets with connected: {text}"
        ),
        other => panic!("{line}: Vite's greeting, got {other:?}\n{}", boot.log()),
    }
    socket.set_read_timeout(Some(READ)).expect("a read timeout");
    socket
}

/// Reads the socket for [`WAIT_PER_SAVE`] and returns whether Vite reported `file`:
/// its own `update` or `full-reload` message, naming the file.
pub fn reported(boot: &Boot, socket: &mut Socket, file: &str, line: &str) -> bool {
    let until = Instant::now() + WAIT_PER_SAVE;
    while Instant::now() < until {
        match socket.next_answering() {
            Ok(Msg::Text(text)) if reports_the_edit(&text, file) => return true,
            Ok(Msg::Text(_)) => {}
            Ok(other) => panic!("{line}: the HMR socket sent {other:?}\n{}", boot.log()),
            Err(err) if err.is_timeout() => {}
            Err(err) => panic!("{line}: the HMR socket: {err}\n{}", boot.log()),
        }
    }
    false
}

/// Whether `text` is Vite's own update, or full reload, for `file`.
pub fn reports_the_edit(text: &str, file: &str) -> bool {
    (text.contains("\"type\":\"update\"") || text.contains("\"type\":\"full-reload\""))
        && text.contains(file)
}

/// Saves the module at `url` (URL form, under the project root) with its first `anchor`
/// replaced by `replacement(n)`, for `n` = 2, 3, … until Vite reports the file. Returns
/// the marker `E2E-EDIT-{n}` of the save that was reported, which `replacement` must put
/// in its text. The module's original text must hold `anchor`.
pub fn edit_until_reported(
    boot: &Boot,
    socket: &mut Socket,
    url: &str,
    anchor: &str,
    replacement: impl Fn(usize) -> String,
    line: &str,
) -> String {
    edit_until_reported_in(&boot.project, boot, socket, url, anchor, replacement, line)
}

/// [`edit_until_reported`] for a Vite root that is not the boot's project folder: `root` is
/// the folder `url` is under (`#543`, a config in a subfolder makes that folder the root).
pub fn edit_until_reported_in(
    root: &Path,
    boot: &Boot,
    socket: &mut Socket,
    url: &str,
    anchor: &str,
    replacement: impl Fn(usize) -> String,
    line: &str,
) -> String {
    let file = Path::new(url)
        .file_name()
        .and_then(|name| name.to_str())
        .expect("a file name");
    let path = root.join(&url[1..]);
    let original = fs::read_to_string(&path).expect("the module to edit");
    assert!(
        original.contains(anchor),
        "{line}: {url} has no {anchor:?} to edit"
    );

    let deadline = Instant::now() + DEADLINE;
    let mut n = 2;
    loop {
        let marker = format!("E2E-EDIT-{n}");
        let text = original.replacen(anchor, &replacement(n), 1);
        fs::write(&path, text).expect("save the module");
        if reported(boot, socket, file, line) {
            return marker;
        }
        assert!(
            Instant::now() < deadline,
            "{line}: Vite never reported the save of {url} (save {n}):\n{}",
            boot.log()
        );
        n += 1;
    }
}

/// Polls `GET path` (bounded) until it answers `200` with `marker` in the body.
pub fn await_served(boot: &Boot, path: &str, marker: &str, line: &str) {
    let deadline = Instant::now() + DEADLINE;
    loop {
        let reply = boot.get(path);
        if reply.status == 200 && reply.body.contains(marker) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{line}: GET {path} never served {marker}:\n{}",
            boot.log()
        );
        sleep(Duration::from_millis(200));
    }
}
