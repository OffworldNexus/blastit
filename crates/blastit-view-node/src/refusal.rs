//! The sentences a Node view's boot probe refuses with (`ADR-0018` point 5, #643, #679).
//!
//! The probe reads the view's channel and pipes (`probe.rs`). This module says what a view that
//! ended, or whose channel failed, means, and whose failure it is: [`ReadyRefusal`] names the
//! app's own code or the probe's own setup. The sentence quotes at most one line the bootstrap
//! wrote, or Node's own error line, and never the application's source or a stack frame.

use blastit_sys::ExitStatus;

use crate::spawn::PROBE_NOT_STARTED;

/// The most of one quoted line a boot refusal keeps.
const LINE_MAX: usize = 400;

/// The most of the error line a save's refusal keeps (#643).
const ERROR_MAX: usize = 300;

/// What the bootstrap prefixes every line it writes to stderr with.
const BOOTSTRAP_PREFIX: &str = "blastit view: ";

/// Why a boot probe never saw `READY` (#679): the entry's own failure, or the probe's channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadyRefusal {
    /// The view ended, or outlived its limit, without loading the entry: the app's own code.
    Entry(String),
    /// The probe itself could not run: the view never reached `node`, or the probe's channel to
    /// it could not be read. Not the app's code.
    Probe(String),
}

impl std::fmt::Display for ReadyRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Entry(sentence) | Self::Probe(sentence) => f.write_str(sentence),
        }
    }
}

/// The refusal for a view that closed its channel before `READY` (#679).
///
/// A view that ended with its own exit code is the app's failure, unless the code is the
/// probe's own `PROBE_NOT_STARTED`. A view killed by a signal, or with no status at all (an
/// out-of-memory kill, an external `SIGKILL`), is the environment's failure: it refuses the boot
/// as a probe refusal, never as the app's.
pub(crate) fn refused_at_close(
    route: &str,
    status: Option<ExitStatus>,
    stderr: &[u8],
) -> ReadyRefusal {
    let app_code = matches!(&status, Some(ExitStatus::Code(code)) if *code != PROBE_NOT_STARTED);
    let sentence = refusal(route, status, stderr);
    if app_code {
        ReadyRefusal::Entry(sentence)
    } else {
        ReadyRefusal::Probe(sentence)
    }
}

/// The refusal for a view that closed its channel before `READY`: the sentence
/// the bootstrap wrote, or the one the child sequence wrote for `route` before the
/// exec (`view <route>: exec node: …`), else the exit status.
pub(crate) fn refusal(route: &str, status: Option<ExitStatus>, stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let child_prefix = format!("view {route}: ");
    let sentence = text
        .lines()
        .filter_map(|line| {
            line.strip_prefix(BOOTSTRAP_PREFIX)
                .or_else(|| line.strip_prefix(child_prefix.as_str()))
        })
        .map(|line| clip(line.trim(), LINE_MAX))
        .find(|line| !line.is_empty());
    if let Some(sentence) = sentence {
        return sentence;
    }
    let how = status.map_or_else(
        || "ended".to_owned(),
        |status| format!("stopped ({status})"),
    );
    format!(
        "the view {how} before it reported READY while loading the entry; its own error is \
         not copied here, so run `node <entry file>` from the project to see what it prints"
    )
}

/// The refusal a save's check gives (#643). The bootstrap's own line is the one source when
/// it wrote one: under `blastit dev` it is `<class>: <message> (<file>:<line>)`, already
/// project-relative and bounded. Without it (Node failed before the bootstrap could catch the
/// error), the line is built the same way from Node's own report: its last error line, with
/// the project root dropped, and the `file:line` header of an entry under `root`. Node's
/// source frame and its stack are never copied. With neither, the boot refusal's wording stands.
pub(crate) fn save_refusal(
    route: &str,
    status: Option<ExitStatus>,
    stderr: &[u8],
    root: &std::path::Path,
) -> String {
    let text = String::from_utf8_lossy(stderr);
    let child_prefix = format!("view {route}: ");
    let bootstrap = text
        .lines()
        .filter_map(|line| {
            line.strip_prefix(BOOTSTRAP_PREFIX)
                .or_else(|| line.strip_prefix(child_prefix.as_str()))
        })
        .map(|line| clip(line.trim(), LINE_MAX))
        .find(|line| !line.is_empty());
    if let Some(bootstrap) = bootstrap {
        return bootstrap;
    }
    let inside = format!("{}/", root.display());
    // Node prints the error after the source frame, so the last error line is the one it raised.
    let Some(error) = text
        .lines()
        .map(str::trim)
        .rfind(|line| is_error_line(line))
        .map(|line| clip(&line.replace(&inside, ""), ERROR_MAX))
    else {
        return refusal(route, status, stderr);
    };
    match text
        .lines()
        .find_map(|line| entry_header(line.trim(), root))
    {
        Some(header) => format!("{error} ({header})"),
        None => error,
    }
}

/// `line` as Node names a source position, `file:line` or `file:///…:line`, when the file is
/// under `root` and has no `..` in it. The path is returned relative to `root`.
fn entry_header(line: &str, root: &std::path::Path) -> Option<String> {
    use std::path::{Component, Path};

    let line = line.strip_prefix("file://").unwrap_or(line);
    let (path, number) = line.rsplit_once(':')?;
    if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let path = Path::new(path);
    if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
        return None;
    }
    let relative = path.strip_prefix(root).ok()?;
    Some(format!("{}:{number}", relative.display()))
}

/// Whether `line` is an error line in Node's own form: `Kind: message` or `Kind [CODE]:
/// message`, where `Kind` is `SyntaxError`, `TypeError`, … or a plain `Error`. A source line
/// such as `Error('x')` or `Error.captureStackTrace(this)` is not one.
fn is_error_line(line: &str) -> bool {
    const KINDS: [&str; 7] = [
        "SyntaxError",
        "TypeError",
        "ReferenceError",
        "RangeError",
        "EvalError",
        "URIError",
        "Error",
    ];
    KINDS.iter().any(|kind| {
        let Some(rest) = line.strip_prefix(kind) else {
            return false;
        };
        let after_code = match rest.strip_prefix(" [") {
            Some(code_and_rest) => match code_and_rest.split_once(']') {
                Some((code, tail))
                    if !code.is_empty()
                        && code
                            .bytes()
                            .all(|byte| byte.is_ascii_uppercase() || byte == b'_') =>
                {
                    tail
                }
                _ => return false,
            },
            None => rest,
        };
        after_code.starts_with(':')
    })
}

/// The refusal for a channel that could not be read at all.
pub(crate) fn channel_refusal(reason: &str) -> String {
    format!("the view's channel could not be read: {reason}")
}

fn clip(line: &str, max: usize) -> String {
    match line.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    const ROOT: &str = "/home/app";

    /// The save refusal `stderr` gives, for a view on `site` under [`ROOT`].
    fn save(stderr: &str) -> String {
        save_refusal("site", None, stderr.as_bytes(), Path::new(ROOT))
    }

    #[test]
    fn a_save_refusal_names_the_entry_and_its_error_and_never_the_source() {
        let stderr = "file:///home/app/server.mjs:3\n  throw new Error('boom');\n  ^\n\n\
                      Error: boom\n    at file:///home/app/server.mjs:3:9\n\nNode.js v22.0.0\n";
        assert_eq!(save(stderr), "Error: boom (server.mjs:3)");
    }

    #[test]
    fn a_source_line_that_reads_like_an_error_call_is_never_copied() {
        let stderr = "/home/app/server.mjs:4\n    Error.captureStackTrace(this);\n    ^\n\n\
                      Error('x') was not thrown\nError: boom\n";
        let sentence = save(stderr);
        assert_eq!(sentence, "Error: boom (server.mjs:4)");
        assert!(!sentence.contains("captureStackTrace") && !sentence.contains("was not thrown"));
    }

    #[test]
    fn a_header_outside_the_project_root_or_through_dotdot_is_not_copied() {
        let outside = save("/etc/passwd:5\nError: boom\n");
        assert_eq!(outside, "Error: boom");
        let traversal = save("/home/app/../etc/server.mjs:2\nError: boom\n");
        assert_eq!(traversal, "Error: boom");
        let sibling = save("/home/application/server.mjs:2\nError: boom\n");
        assert_eq!(sibling, "Error: boom");
    }

    #[test]
    fn a_node_module_error_keeps_its_code_and_message_without_the_project_root() {
        let stderr = "Error [ERR_MODULE_NOT_FOUND]: Cannot find module '/home/app/no.mjs' \
                      imported from /home/app/server.mjs\n";
        assert_eq!(
            save(stderr),
            "Error [ERR_MODULE_NOT_FOUND]: Cannot find module 'no.mjs' imported from server.mjs"
        );
    }

    #[test]
    fn a_bootstrap_line_that_quotes_the_error_is_the_one_copy() {
        let sentence = save("blastit view: Error: boom\nError: boom\n");
        assert_eq!(sentence, "Error: boom");
    }

    #[test]
    fn the_dev_bootstrap_line_is_the_save_refusal_and_nothing_node_printed_is_added() {
        let stderr = "file:///home/app/server.mjs:2\n  throw new Error('boom');\n\n\
                      blastit view: the entry did not load: Error: boom (server.mjs:2)\n\
                      Error: boom\n    at file:///home/app/server.mjs:2:7\n";
        assert_eq!(
            save(stderr),
            "the entry did not load: Error: boom (server.mjs:2)"
        );
    }

    #[test]
    fn an_error_line_is_clipped_to_its_bound() {
        let long = format!("Error: {}\n", "x".repeat(ERROR_MAX * 2));
        let sentence = save(&long);
        assert_eq!(sentence.chars().count(), ERROR_MAX + 1);
        assert!(sentence.ends_with('…'));
    }

    #[test]
    fn with_nothing_to_quote_the_boot_wording_stands() {
        let sentence = save("warning: something else\n");
        assert!(sentence.contains("its own error is not copied here"));
    }

    #[test]
    fn a_view_that_exits_with_its_own_code_is_the_apps_failure() {
        let refused = refused_at_close("site", Some(ExitStatus::Code(1)), b"");
        assert!(matches!(refused, ReadyRefusal::Entry(_)), "{refused:?}");
    }

    #[test]
    fn a_view_killed_by_a_signal_or_with_no_status_is_the_probes_failure() {
        let killed = refused_at_close("site", Some(ExitStatus::Signal(9)), b"");
        assert!(matches!(killed, ReadyRefusal::Probe(_)), "{killed:?}");
        let unknown = refused_at_close("site", None, b"");
        assert!(matches!(unknown, ReadyRefusal::Probe(_)), "{unknown:?}");
    }

    #[test]
    fn a_view_that_never_reached_node_is_the_probes_failure() {
        let never = refused_at_close("site", Some(ExitStatus::Code(PROBE_NOT_STARTED)), b"");
        assert!(matches!(never, ReadyRefusal::Probe(_)), "{never:?}");
    }
}
