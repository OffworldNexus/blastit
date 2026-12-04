//! The dev-only loaded-file report of one PHP view (`ADR-0014`): the datagram
//! sender, the compiled→source memo, and the scan that finds a template's source
//! inside a compiled artefact. Everything here is best effort.

use std::collections::{BTreeSet, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use blastit_php_sapi::FileSink;
use blastit_view::loaded::{LoadedReport, Reporter};
use blastit_view::sync::lock;

// The dev-only loaded-file report a PHP view is handed (`ADR-0014`) is the
// transport's: one `LoadedReport` type for every backend (design §4.2.1). The
// socket is the write end of this view's own `AF_UNIX SOCK_DGRAM` socketpair —
// created before the fork, inherited in the child's keep list, never passed
// through the environment.

/// One PHP view's report: the datagram sender and the
/// compiled→source memo, over the sink the *loader* owns.
///
/// The `FileSink` is not a field here, on purpose: `Loaded::install_file_sink`
/// takes it by value and keeps it in a `Box` for the process lifetime, which is
/// what makes the address the shim holds sound. Every method below is handed a
/// `&FileSink` borrowed from the loader (`Loaded::file_sink`), so there is
/// exactly one owner and no address this struct could invalidate. Everything
/// here is best effort — nothing returns an error, because a reporting failure
/// must never fail a request.
#[derive(Debug)]
pub(super) struct PhpFileReport {
    /// The sender and the memo for the compiled→source map.
    state: Mutex<FileReportState>,
}

/// The report's mutable half, kept under one lock so a request either sends
/// its batch or does not, never half of it.
#[derive(Debug)]
struct FileReportState {
    /// The view's datagram sender.
    reporter: Reporter,
    /// Whether this source's one `boot` datagram is still owed. A view's first
    /// report replaces its set; an empty report sends nothing at all, so the
    /// boot stays owed until there is something to replace it with.
    boot_pending: bool,
    /// Compiled artefact → the template sources it names. A compiled Blade or
    /// Twig file never changes which template it was built from, so the read
    /// happens once per file rather than once per request.
    sources: HashMap<PathBuf, Vec<String>>,
}

impl PhpFileReport {
    /// Wraps the view's socket, or `None` when it cannot be made non-blocking.
    pub(super) fn new(report: LoadedReport) -> Option<Self> {
        let reporter = Reporter::new(report.socket, report.source).ok()?;
        Some(Self {
            state: Mutex::new(FileReportState {
                reporter,
                boot_pending: true,
                sources: HashMap::new(),
            }),
        })
    }

    /// Forgets the previous request's snapshot.
    pub(super) fn begin(&self, sink: &FileSink) {
        sink.clear();
    }

    /// Sends what this request loaded, once it has run.
    ///
    /// Called after the response is on the wire and before `DONE`, so the batch
    /// names exactly the files this request depended on. A batch with nothing in
    /// it is not sent: an empty report is not news, and the codec's `send`
    /// already treats it that way.
    pub(super) fn finish(&self, sink: &FileSink) {
        let paths = sink.take();
        if paths.is_empty() {
            return;
        }
        let mut state = lock(&self.state);
        let mut all: BTreeSet<String> = paths.iter().cloned().collect();
        all.extend(template_sources(&paths, &mut state.sources));
        let paths: Vec<String> = all.into_iter().collect();
        let boot = state.boot_pending;
        let sent = state.reporter.send(boot, &paths);
        if sent.datagrams > 0 {
            // The `boot` flag went out with the first datagram of this send.
            state.boot_pending = false;
        }
    }
}

/// How much of one reported file the compiled→source map scans.
///
/// Blade's `/**PATH … ENDPATH**/` header is the first line of the compiled
/// file and Twig's `getSourceContext()` is within the first kilobyte; 4 KiB is
/// far past both and keeps the read bounded for a huge bundled artefact.
const MAP_READ_BYTES: u64 = 4096;

/// How many reported files one request scans for a source marker. A memo hit
/// costs no read and does not count, so a steady-state view scans nothing.
const MAX_MAP_FILES: usize = 128;

/// How many compiled→source entries the memo keeps at most.
///
/// The bound is on the **memo**, not on the results: once it holds this many
/// entries nothing new is remembered, so a long-lived view's map cannot grow
/// without limit even if every request names a fresh artefact. A miss past the
/// bound still reports its sources — it is simply rescanned next time, and one
/// request's rescan budget is [`MAX_MAP_FILES`].
const MAX_MAP_ENTRIES: usize = 4096;

/// The template sources named by the compiled artefacts among `paths`.
///
/// This is the compiled→source half of the report (`docs/research/
/// 2026-11-16-dev-fanotify-reload.md` §2.3): a framework compiles a template to
/// PHP and the artefact carries its source's absolute path, so the `.twig` /
/// `.blade.php` a route actually used is reported too — without touching PHP's
/// plain-file stream wrapper or `open_basedir`, both of which stay exactly as
/// they are.
///
/// Every failure is "no source": an unreadable file, a non-UTF-8 name and a
/// budget that is spent all contribute nothing, and nothing here can fail a
/// request.
fn template_sources(paths: &[String], memo: &mut HashMap<PathBuf, Vec<String>>) -> Vec<String> {
    let mut out = BTreeSet::new();
    let mut scanned = 0usize;
    for path in paths {
        let key = PathBuf::from(path);
        if let Some(sources) = memo.get(&key) {
            out.extend(sources.iter().cloned());
            continue;
        }
        if scanned >= MAX_MAP_FILES {
            continue;
        }
        scanned += 1;
        let sources = sources_in_file(&key);
        // The memo is bounded, empties included: `!sources.is_empty() ||
        // memo.len() < MAX_MAP_ENTRIES` kept inserting compiled artefacts past
        // the cap (an empty entry is still an entry), so a view that met a new
        // artefact on every request grew this map forever.
        if memo.len() < MAX_MAP_ENTRIES {
            memo.insert(key, sources.clone());
        }
        out.extend(sources);
    }
    out.into_iter().collect()
}

/// The template sources `path` names, or nothing when it is not a compiled
/// artefact (the ordinary case: most included files are hand-written PHP).
fn sources_in_file(path: &Path) -> Vec<String> {
    let Ok(file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let mut prefix = Vec::new();
    // `take` is the bound: a huge file is read to `MAP_READ_BYTES` and no more.
    if file.take(MAP_READ_BYTES).read_to_end(&mut prefix).is_err() {
        return Vec::new();
    }
    // The prefix may end in the middle of a codepoint; a lossy view is what a
    // text scan wants, and it cannot panic.
    let text = String::from_utf8_lossy(&prefix);
    let mut out = BTreeSet::new();
    for source in compiled_sources(&text) {
        if let Some(source) = absolute(&source) {
            out.insert(source);
        }
    }
    out.into_iter().collect()
}

/// The template source paths a compiled artefact's text names.
///
/// Two markers, because two frameworks:
///
/// * Blade writes `<?php /**PATH /app/resources/views/welcome.blade.php
///   ENDPATH**/ ?>` as the artefact's first line;
/// * Twig's `getSourceContext()` returns `new Source("", "<name>", "<absolute
///   path>")`, so the absolute literals of that method are the template.
fn compiled_sources(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let open = "/**PATH ";
    let close = " ENDPATH**/";
    let mut at = 0usize;
    while let Some(offset) = text.get(at..).and_then(|rest| rest.find(open)) {
        let start = at + offset + open.len();
        let Some(end) = text.get(start..).and_then(|rest| rest.find(close)) else {
            break;
        };
        out.push(text[start..start + end].to_owned());
        at = start + end;
    }
    if let Some(method) = text.find("getSourceContext") {
        // One method's worth of text, not the whole file: a compiled Twig
        // template is a few kilobytes and the `Source` is at the top.
        let window: String = text[method..].chars().take(1024).collect();
        for literal in quoted(&window) {
            if literal.starts_with('/') {
                out.push(literal.to_owned());
            }
        }
    }
    out
}

/// The single- or double-quoted runs of `text`, in order.
///
/// A backslash escapes the next byte, so an escaped quote does not end a run;
/// the scan works on bytes and each run is converted to `str` on its own, which
/// keeps a non-UTF-8 byte from losing the rest of the text.
fn quoted(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut index = 0usize;
    while index < bytes.len() {
        let quote = bytes[index];
        if quote != b'"' && quote != b'\'' {
            index += 1;
            continue;
        }
        let start = index + 1;
        let mut end = start;
        while end < bytes.len() && bytes[end] != quote {
            if bytes[end] == b'\\' {
                end += 1;
            }
            end += 1;
        }
        if end >= bytes.len() {
            break;
        }
        if let Ok(run) = std::str::from_utf8(&bytes[start..end]) {
            out.push(run);
        }
        index = end + 1;
    }
    out
}

/// `path` as the filesystem resolves it, when it is an absolute path that
/// resolves to a UTF-8 one — the same normalisation the sink applies, so a
/// template and a file included through a symlink are one entry in the report.
fn absolute(path: &str) -> Option<String> {
    if path.is_empty() || path.contains('\0') || !Path::new(path).is_absolute() {
        return None;
    }
    match std::fs::canonicalize(path) {
        Ok(resolved) => Some(
            resolved
                .to_str()
                .map_or_else(|| path.to_owned(), str::to_owned),
        ),
        Err(_) => Some(path.to_owned()),
    }
}
