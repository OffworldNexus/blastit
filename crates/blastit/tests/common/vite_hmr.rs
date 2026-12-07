//! Vite's HMR socket as a browser reads it, for the Vite legs: the `vite-hmr` upgrade,
//! Vite's `connected` greeting, and a real save of one source file that is repeated
//! until Vite reports that file (its own `update` or `full-reload` message naming it).
//! After that a fresh `GET` shows the saved text, and the module graph a browser walks from
//! the page's entry is `200` JavaScript throughout, reaching Vite's optimized dependencies.
//! `e2e_node_vite.rs`, `e2e_node_vite_matrix.rs` and `e2e_node_hmr_frameworks.rs` share it, on every
//! Node under test. [`Report`] tells an `update` (state kept) from a `full-reload` (state lost).

use std::collections::HashSet;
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

/// Vite's report of one save: its `update` (the module is swapped in place, so the page keeps
/// its state) or its `full-reload` (the page reloads, and its state is lost).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Report {
    Update,
    FullReload,
}

/// Reads the socket for [`WAIT_PER_SAVE`] and returns which report Vite sent for `file`, or `None`
/// when no message named it in time.
pub fn reported_kind(boot: &Boot, socket: &mut Socket, file: &str, line: &str) -> Option<Report> {
    let until = Instant::now() + WAIT_PER_SAVE;
    while Instant::now() < until {
        match socket.next_answering() {
            Ok(Msg::Text(text)) => {
                if let Some(kind) = report_for(&text, file) {
                    return Some(kind);
                }
            }
            Ok(other) => panic!("{line}: the HMR socket sent {other:?}\n{}", boot.log()),
            Err(err) if err.is_timeout() => {}
            Err(err) => panic!("{line}: the HMR socket: {err}\n{}", boot.log()),
        }
    }
    None
}

/// The report `text` is for `file`, when `text` is one of Vite's own update or full-reload
/// messages naming it.
pub fn report_for(text: &str, file: &str) -> Option<Report> {
    if !text.contains(file) {
        None
    } else if text.contains("\"type\":\"update\"") {
        Some(Report::Update)
    } else if text.contains("\"type\":\"full-reload\"") {
        Some(Report::FullReload)
    } else {
        None
    }
}

/// Where one HMR edit lands: the Vite root `root`, the module `url` under it (URL form), and the
/// `anchor` text the edit replaces, once. `root` is the folder `url` is under: the boot's project,
/// or a subfolder that a config makes the Vite root (`#543`).
pub struct ModuleEdit<'a> {
    pub root: &'a Path,
    pub url: &'a str,
    pub anchor: &'a str,
}

/// The file name of a module URL, as Vite's `update` names it.
pub fn file_name(url: &str) -> &str {
    url.rsplit('/').next().unwrap_or(url)
}

/// Saves the module of `boot`'s project at `url`, with its first `anchor` replaced by
/// `replacement(n)`, for `n` = 2, 3, … until Vite reports the file. Returns the marker
/// `E2E-EDIT-{n}` of the save that was reported, which `replacement` must put in its text. The
/// module's original text must hold `anchor`.
pub fn edit_until_reported(
    boot: &Boot,
    socket: &mut Socket,
    url: &str,
    anchor: &str,
    replacement: impl Fn(usize) -> String,
    line: &str,
) -> String {
    let edit = ModuleEdit {
        root: &boot.project,
        url,
        anchor,
    };
    edit_until_kind(edit, boot, socket, replacement, line).0
}

/// [`edit_until_reported`] for the module `edit` names, which also returns the report that ended
/// the wait: Vite's `update`, or its `full-reload`.
pub fn edit_until_kind(
    edit: ModuleEdit,
    boot: &Boot,
    socket: &mut Socket,
    replacement: impl Fn(usize) -> String,
    line: &str,
) -> (String, Report) {
    let ModuleEdit { root, url, anchor } = edit;
    let file = file_name(url);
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
        if let Some(kind) = reported_kind(boot, socket, file, line) {
            return (marker, kind);
        }
        assert!(
            Instant::now() < deadline,
            "{line}: Vite never reported the save of {url} (save {n}):\n{}",
            boot.log()
        );
        n += 1;
    }
}

/// Polls `GET path` (bounded by `within`) until it answers `200` with `marker` in the body.
pub fn await_served(boot: &Boot, path: &str, marker: &str, line: &str, within: Duration) {
    let deadline = Instant::now() + within;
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

/// The most modules one walk may fetch: a graph this large is a failure, not a long run.
const MAX_MODULES: usize = 400;
/// How long one module request of a walk may wait. A request Vite holds (a dependency
/// optimizer that was never started) fails the walk here, not the leg's whole budget.
const WALK_READ: Duration = Duration::from_secs(30);
/// Where Vite writes the dependencies it optimized, under the project root.
const OPTIMIZED: &str = "/node_modules/.vite/deps/";

/// Walks the module graph a browser loads from `entries`, depth first, fetching each module
/// once: it answers `200` JavaScript, and its absolute-path imports (static, `export … from`
/// and `import()`) are fetched next. With `expects_optimized_deps`, the walk must reach a
/// module of Vite's optimized dependencies, since the app imports one.
pub fn walk_module_graph(
    boot: &Boot,
    entries: &[String],
    expects_optimized_deps: bool,
    line: &str,
) {
    let mut stack: Vec<String> = entries.iter().rev().cloned().collect();
    let mut seen: HashSet<String> = HashSet::new();
    let mut optimized = false;
    while let Some(url) = stack.pop() {
        if !seen.insert(url.clone()) {
            continue;
        }
        assert!(
            seen.len() <= MAX_MODULES,
            "{line}: the module graph exceeds {MAX_MODULES} modules (at {url})"
        );
        let reply = boot.try_get(&url, WALK_READ).unwrap_or_else(|| {
            panic!(
                "{line}: GET {url} did not answer within {WALK_READ:?}:\n{}",
                boot.log()
            )
        });
        assert_eq!(reply.status, 200, "{line}: GET {url}: {}", boot.log());
        let kind = reply.header("content-type").unwrap_or("");
        assert!(
            kind.starts_with("text/javascript") || kind.starts_with("application/javascript"),
            "{line}: {url} is served as {kind:?}, not JavaScript"
        );
        optimized |= url.starts_with(OPTIMIZED);
        for next in specifiers(&reply.body).into_iter().rev() {
            if !seen.contains(&next) {
                stack.push(next);
            }
        }
    }
    assert!(
        !expects_optimized_deps || optimized,
        "{line}: the module graph from {entries:?} reaches no {OPTIMIZED} module:\n{}",
        boot.log()
    );
}

/// The module URLs an html page loads: each `<script type="module">`'s `src` (in either
/// quote), and the absolute-path modules its inline module text imports, read by
/// [`specifiers`] and with its limits. A `<script>` tag with no closing `>` ends the scan.
pub fn page_module_urls(html: &str) -> Vec<String> {
    let mut urls = Vec::new();
    let mut rest = html;
    while let Some(at) = rest.find("<script") {
        let tag_on = &rest[at..];
        let Some(close) = tag_on.find('>') else {
            break;
        };
        let tag = &tag_on[..close];
        let text_on = &tag_on[close + 1..];
        let text_len = text_on.find("</script>").unwrap_or(text_on.len());
        if tag.contains("type=\"module\"") || tag.contains("type='module'") {
            if let Some(src) =
                src_attribute(tag).filter(|src| src.starts_with('/') && !src.starts_with("//"))
            {
                urls.push(src.to_owned());
            }
            urls.extend(specifiers(&text_on[..text_len]));
        }
        rest = &text_on[text_len..];
    }
    urls
}

/// The `src` of a `<script>` tag, written in double or single quotes.
fn src_attribute(tag: &str) -> Option<&str> {
    ['"', '\''].into_iter().find_map(|quote| {
        tag.split_once(format!(" src={quote}").as_str())
            .and_then(|(_, after)| after.split_once(quote))
            .map(|(src, _)| src)
    })
}

/// The absolute-path modules `source` imports, in the forms a browser requests them:
/// `import … from "/x"`, `import "/x"`, `export … from "/x"` and `import("/x")`, each in
/// double or single quotes.
///
/// This is a hand-rolled scan, not a JavaScript parser (no lexer dependency), and it has
/// known limits: it misses an import list with a string module name
/// (`import {"a-b" as c} from "/x"`), a dynamic `import()` whose argument is a variable or a
/// template literal, and a specifier that is not a plain quoted string. A module it misses
/// is not walked, so a leg that needs one must name it in its own list.
fn specifiers(source: &str) -> Vec<String> {
    let bytes = source.as_bytes();
    let mut found = Vec::new();
    for keyword in ["import", "export"] {
        for (at, _) in source.match_indices(keyword) {
            let after = at + keyword.len();
            let glued_before = at > 0 && is_word(bytes[at - 1]);
            let glued_after = bytes.get(after).is_some_and(|&b| is_word(b));
            if glued_before || glued_after {
                continue;
            }
            let rest = source[after..].trim_start();
            let spec = if keyword == "import" && rest.starts_with('(') {
                quoted(rest[1..].trim_start())
            } else if keyword == "import" && rest.starts_with(['"', '\'']) {
                quoted(rest)
            } else {
                from_clause(rest)
            };
            if let Some(spec) = spec.filter(|spec| spec.starts_with('/') && !spec.starts_with("//"))
            {
                found.push(spec.to_owned());
            }
        }
    }
    found
}

/// Whether `b` can continue an identifier, or is a `.` (so `import.meta` is not an import).
fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$' | b'.')
}

/// The module of a `from "…"` clause that `rest` (the text after `import`/`export`) starts
/// with, when the clause holds only names, `*`, commas and braces before its `from`. A
/// clause with a string module name (`{"a-b" as c}`) is not read (see [`specifiers`]).
fn from_clause(rest: &str) -> Option<&str> {
    let end = rest.find(|c: char| !(c.is_alphanumeric() || " \t\r\n,{}*$_".contains(c)))?;
    let (names, module) = rest.split_at(end);
    if names.trim_end().ends_with("from") {
        quoted(module)
    } else {
        None
    }
}

/// The text inside the quotes `text` opens with, when it opens with one. Both quote
/// characters are read, but an escaped quote ends the text early (`"a\"b"` reads as `a\`):
/// see [`specifiers`] for the limits of this scan.
fn quoted(text: &str) -> Option<&str> {
    let quote = text.chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let body = &text[1..];
    body.find(quote).map(|end| &body[..end])
}
