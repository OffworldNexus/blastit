//! Dev-only error pages (prototype, issue #614 idea b). Never merged.
//!
//! Only a `blastit dev` boot (`!SchedulerConfig::production`) reaches this module.
//! The scheduler keeps the last lines each view printed (`Ctl::Output` from init)
//! and each view's exit (`Ctl::Exited`), and renders one self-contained HTML page
//! for a 5xx the view or the scheduler answers before any byte of a body is out.

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use blastit_frame::ExitStatus;
use blastit_frame::RespHead;
use tokio::time::Instant;

/// Bytes of a view's `5xx` body held back for inspection before it is spilled.
pub(super) const MAX_HELD_BYTES: usize = 64 * 1024;

/// A view's `5xx` head and body, held until its end so the answer can be replaced.
#[derive(Debug)]
pub(super) struct Held {
    pub(super) head: RespHead,
    pub(super) body: Vec<u8>,
}

/// Lines kept across all views; the oldest go first.
const MAX_LINES: usize = 2000;
/// Lines one page shows for its request window.
const MAX_SHOWN: usize = 40;
/// Bytes one page shows of app output.
const MAX_SHOWN_BYTES: usize = 8 * 1024;
/// Exits kept, the oldest dropped first.
const MAX_EXITS: usize = 256;
/// Bytes of a view's 5xx body that are inspected for a stack before replacing it.
const MAX_GENERIC_BYTES: usize = 4096;

/// One line a view printed, with when the scheduler received it.
#[derive(Debug, Clone)]
pub(super) struct DevLine {
    pub(super) pid: u32,
    pub(super) at: Instant,
    pub(super) stream: u32,
    pub(super) line: String,
}

/// How long a decided page waits for init to forward the view's last lines.
/// init reads the view's stderr and sends it over `ctl.chan`, a different
/// channel from the one the view's response came on, so the answer can overtake
/// the lines it explains (measured: the traceback arrived after the page).
const GRACE: Duration = Duration::from_millis(100);

/// What a page needs once the grace is over: copied at the decision, because the
/// request itself is gone by then.
#[derive(Debug)]
pub(super) struct PageSeed {
    pub(super) status: u16,
    pub(super) reason: String,
    pub(super) method: String,
    pub(super) target: String,
    pub(super) route: String,
    pub(super) pid: Option<u32>,
    pub(super) since: Instant,
    pub(super) cause: Cause,
}

/// A page decided on, waiting for its grace to end.
#[derive(Debug)]
pub(super) struct Deferred {
    pub(super) stream_id: u32,
    pub(super) due: Instant,
    pub(super) seed: PageSeed,
}

/// What the scheduler remembers for a dev page: app output, exits and pages
/// waiting for their grace.
#[derive(Debug, Default)]
pub(super) struct DevLog {
    lines: VecDeque<DevLine>,
    exits: BTreeMap<u32, (ExitStatus, SystemTime)>,
    pending: VecDeque<Deferred>,
}

impl DevLog {
    /// Queues a page to be written once its grace is over.
    pub(super) fn defer(&mut self, stream_id: u32, seed: PageSeed) {
        self.pending.push_back(Deferred {
            stream_id,
            due: Instant::now() + GRACE,
            seed,
        });
    }

    /// When the next queued page is due, if any is queued.
    pub(super) fn due_at(&self) -> Option<Instant> {
        self.pending.front().map(|deferred| deferred.due)
    }

    /// Takes every queued page whose grace has ended by `now`.
    pub(super) fn take_due(&mut self, now: Instant) -> Vec<Deferred> {
        let mut due = Vec::new();
        while self
            .pending
            .front()
            .is_some_and(|deferred| deferred.due <= now)
        {
            due.extend(self.pending.pop_front());
        }
        due
    }

    /// Records one line a view printed.
    pub(super) fn push_line(&mut self, pid: u32, stream: u32, line: String) {
        if self.lines.len() == MAX_LINES {
            self.lines.pop_front();
        }
        self.lines.push_back(DevLine {
            pid,
            at: Instant::now(),
            stream,
            line,
        });
    }

    /// Records how a view process ended, as init reported it.
    pub(super) fn note_exit(&mut self, pid: u32, status: ExitStatus) {
        if self.exits.len() >= MAX_EXITS {
            let oldest = self.exits.iter().next().map(|(pid, _)| *pid);
            if let Some(oldest) = oldest {
                self.exits.remove(&oldest);
            }
        }
        self.exits.insert(pid, (status, SystemTime::now()));
    }

    /// How a view process ended, if init has said.
    pub(super) fn exit_of(&self, pid: u32) -> Option<ExitStatus> {
        self.exits.get(&pid).map(|(status, _)| *status)
    }

    /// The last lines `pid` printed at or after `from`, oldest first, capped.
    pub(super) fn window(&self, pid: u32, from: Instant) -> Vec<&DevLine> {
        let mut lines: Vec<&DevLine> = self
            .lines
            .iter()
            .filter(|line| line.pid == pid && line.at >= from)
            .collect();
        let skip = lines.len().saturating_sub(MAX_SHOWN);
        lines.drain(..skip);
        lines
    }
}

/// Why the page replaces the answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Cause {
    /// The view process ended, or its channel closed, before it answered (`502`).
    ViewDied,
    /// The request ran past its dispatch timeout (`504`).
    Timeout,
    /// The view answered a `5xx` whose body is empty or generic.
    ViewAnswered,
}

/// The facts one page is rendered from.
pub(super) struct PageFacts<'a> {
    pub(super) status: u16,
    pub(super) reason: &'a str,
    pub(super) method: &'a str,
    pub(super) target: &'a str,
    pub(super) route: &'a str,
    pub(super) pid: Option<u32>,
    pub(super) exit: Option<ExitStatus>,
    pub(super) cause: Cause,
    pub(super) lines: Vec<&'a DevLine>,
    pub(super) when: SystemTime,
}

/// Whether a `5xx` body the view sent is generic enough to replace: empty, or a
/// short framework page with no stack in it.
pub(super) fn replaceable(body: &[u8]) -> bool {
    let text = String::from_utf8_lossy(body);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return true;
    }
    if body.len() > MAX_GENERIC_BYTES {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    let stack = ["traceback", "stack", "exception", "<pre", "at /"]
        .iter()
        .any(|marker| lower.contains(marker));
    // The runtimes' own generic answers (`handler failed`, the empty PHP 500) and
    // the frameworks' generic pages. An app's own sentence matches none of these.
    let generic = [
        "handler failed",
        "internal server error",
        "server error",
        "bad gateway",
        "error",
    ]
    .iter()
    .any(|marker| lower.contains(marker));
    !stack && generic
}

/// The page itself: one self-contained HTML document, every value escaped.
pub(super) fn render(facts: &PageFacts<'_>) -> String {
    let mut html = String::with_capacity(4096);
    let title = format!("{} {}", facts.status, facts.reason);
    html.push_str("<!doctype html><html><head><meta charset=\"utf-8\">");
    html.push_str("<title>Blastit dev: ");
    push_escaped(&mut html, &title);
    html.push_str("</title><style>body{font:14px/1.45 system-ui,sans-serif;margin:2rem auto;max-width:56rem;padding:0 1rem;color:#1a1a1a}h1{font-size:1.4rem}dl{display:grid;grid-template-columns:max-content 1fr;gap:.25rem 1rem}dt{color:#666}code,pre{font-family:ui-monospace,monospace}pre{background:#f4f4f4;padding:.75rem;overflow:auto;white-space:pre-wrap;word-break:break-all}.hint{background:#fff7de;border-left:4px solid #d9a400;padding:.5rem .75rem}.note{color:#666;font-size:12px}</style></head><body>");
    html.push_str("<h1>");
    push_escaped(&mut html, &title);
    html.push_str("</h1><p class=\"hint\">");
    push_escaped(&mut html, &hint(facts));
    html.push_str("</p><dl>");
    row(
        &mut html,
        "request",
        &format!("{} {}", facts.method, facts.target),
    );
    row(&mut html, "time", &format_utc(facts.when));
    row(&mut html, "route", facts.route);
    if let Some(pid) = facts.pid {
        row(&mut html, "view pid", &pid.to_string());
    }
    if let Some(exit) = facts.exit {
        row(&mut html, "exit", &describe_exit(exit));
    }
    html.push_str("</dl><h2>App output during this request</h2>");
    if facts.lines.is_empty() {
        html.push_str("<p>The app printed nothing during this request.</p>");
    } else {
        html.push_str("<pre>");
        let mut shown = 0;
        for line in &facts.lines {
            if shown + line.line.len() > MAX_SHOWN_BYTES {
                break;
            }
            shown += line.line.len() + 1;
            if line.stream == 1 {
                html.push_str("[stderr] ");
            }
            push_escaped(&mut html, &line.line);
            html.push('\n');
        }
        html.push_str("</pre>");
    }
    html.push_str("<p class=\"note\">Blastit dev page. Production answers with the plain body; this page is replaced by it when the process is not in dev mode.</p></body></html>");
    html
}

/// The hint line for a page: what the cause means and what to look at next.
fn hint(facts: &PageFacts<'_>) -> String {
    match (facts.cause, facts.exit) {
        (Cause::Timeout, _) => format!(
            "The app did not answer within the request timeout. Its process (pid {}) is still running, so the request is stuck inside the app.",
            facts.pid.unwrap_or(0)
        ),
        (Cause::ViewDied, Some(ExitStatus::Signal(signal))) => format!(
            "The app process was killed by {} before it answered. A native crash in the runtime or an extension is the usual cause.",
            signal_name(signal)
        ),
        (Cause::ViewDied, Some(ExitStatus::Code(code))) => format!(
            "The app process exited with status {code} before it answered. The output below is what it printed last."
        ),
        (Cause::ViewDied, None) => "The app process ended before it answered, and its exit status had not arrived yet. The output below is what it printed last.".to_string(),
        (Cause::ViewAnswered, _) if facts.lines.is_empty() => "The app answered 500 with an empty or generic body and printed nothing. Some frameworks hide unhandled errors when debug is off (Django with DEBUG=False); add a logging handler that writes to the console.".to_string(),
        (Cause::ViewAnswered, _) => "The app answered 500 with an empty or generic body. The output below is what it printed during this request.".to_string(),
    }
}

/// `signal 11 (SIGSEGV)` or `exit status 1`.
fn describe_exit(exit: ExitStatus) -> String {
    match exit {
        ExitStatus::Signal(signal) => format!("signal {signal} ({})", signal_name(signal)),
        ExitStatus::Code(code) => format!("exit status {code}"),
    }
}

fn signal_name(signal: i32) -> &'static str {
    match signal {
        1 => "SIGHUP",
        2 => "SIGINT",
        4 => "SIGILL",
        6 => "SIGABRT",
        7 => "SIGBUS",
        8 => "SIGFPE",
        9 => "SIGKILL",
        11 => "SIGSEGV",
        13 => "SIGPIPE",
        15 => "SIGTERM",
        _ => "an unnamed signal",
    }
}

fn row(html: &mut String, label: &str, value: &str) {
    html.push_str("<dt>");
    push_escaped(html, label);
    html.push_str("</dt><dd><code>");
    push_escaped(html, value);
    html.push_str("</code></dd>");
}

fn push_escaped(html: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => html.push_str("&amp;"),
            '<' => html.push_str("&lt;"),
            '>' => html.push_str("&gt;"),
            '"' => html.push_str("&quot;"),
            '\'' => html.push_str("&#39;"),
            other => html.push(other),
        }
    }
}

/// `2026-12-07 14:03:09 UTC`, from the Unix epoch without a date crate.
pub(super) fn format_utc(when: SystemTime) -> String {
    let secs = when
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}
