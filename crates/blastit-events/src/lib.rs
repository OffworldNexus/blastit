//! Structured log events and their encoders (ARCHITECTURE.md §8.1).
//!
//! blastit's stdout is an event stream: one event per line, written by init
//! alone. This crate owns the event model and the two wire formats:
//!
//! * [`encode_json`] — one JSON object per line, for the server
//!   (`BLASTIT_LOG_FORMAT=json`, the default);
//! * [`encode_pretty`] — the same event as one coloured, human-readable line
//!   (`BLASTIT_LOG_FORMAT=pretty`).
//!
//! Two properties hold by construction, not by convention:
//!
//! * **Privacy.** §8.1 never logs query strings, header values, request or
//!   response bodies, or SQL parameter values, and the model has no field for
//!   any of them, so no caller can log them. [`RequestInfo::from_target`] is the
//!   only way to set a `path`, and it drops everything from the first `?`; SQL
//!   events carry the normalised
//!   statement with its parameters left as placeholders.
//! * **No field-by-field construction.** Every payload field is private and is
//!   set through a constructor or a `with_*` builder, so a caller cannot place
//!   a value into a field without passing the invariant that field carries —
//!   the query-string stripping above, for instance.
//! * **Size.** Whatever the input, an encoded JSON event is at most
//!   [`MAX_EVENT_BYTES`]: long strings are cut on a character boundary and
//!   named in `"truncated"`, and [`split_app_output`] turns one over-long app
//!   line into several `app.output` events that fit.
//!
//! ```
//! use blastit_events::{encode_json, Component, Event, EventKind, RequestInfo};
//!
//! let info = RequestInfo::from_target("GET", "/products/42/?utm_source=mail")
//!     .with_status(200)
//!     .with_timings(0.1, 18.4)
//!     .with_bytes(0, 5120)
//!     .with_remote_addr("203.0.113.7");
//! let event = Event::now(Component::Scheduler, EventKind::Request(info))
//!     .with_request_id("01JB9")
//!     .with_route("product-detail");
//!
//! let line = encode_json(&event);
//! assert!(line.contains(r#""path":"/products/42/""#));
//! assert!(!line.contains("utm_source"));
//! ```

use time::{OffsetDateTime, UtcOffset};

mod app;
mod dev;
mod json;
mod level;
mod lifecycle;
mod pretty;
mod process;
mod refusal;
mod request;
mod runtime;
mod source;
mod split;
mod sql;
#[cfg(test)]
mod tests;
mod websocket;

pub use app::AppOutput;
pub use dev::{
    DevReload, DevReloadUnavailable, PermissionCause, ReloadBoot, ReloadCheck, ReloadReason,
};
pub use json::{decode_json, encode_json, encode_json_into, restamp_json_into};
pub use level::Level;
pub use lifecycle::{Lifecycle, ManifestWarning};
pub use pretty::{encode_pretty, escape_inline};
pub use process::{
    ExitKind, ProcessCap, ProcessExited, ProcessRetired, ProcessSpawned, ProcessUnowned,
    RetireReason, UnownedAction,
};
pub use refusal::{HttpRejected, InitRefused, PgRefuseReason, PgRefused, RejectReason};
pub use request::{Outcome, RequestInfo};
pub use runtime::{PhpRuntime, Runtime};
pub use source::{Component, Stream};
pub use split::split_app_output;
pub use sql::{SqlDenied, SqlKind};
pub use websocket::WebSocketOpen;

/// Largest encoded event, in bytes.
///
/// DigitalOcean truncates forwarded lines at 2048 bytes and a truncated JSON
/// line cannot be parsed, so §8.1 keeps every event at or below this. Both
/// encoders honour it for any input.
pub const MAX_EVENT_BYTES: usize = 2048;

/// What an event is about; one variant per row of the §8.1 table.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum EventKind {
    /// The routing decision and the outcome of a request.
    Request(RequestInfo),
    /// A websocket the client has its `101` for: the socket is open (ADR-0018
    /// point 8). The `request` event for the same upgrade follows at its close.
    WebSocket(WebSocketOpen),
    /// A statement the database proxy refused.
    SqlDenied(SqlDenied),
    /// A connection to a proxy was refused.
    PgRefused(PgRefused),
    /// A request was refused before reaching the scheduler.
    HttpRejected(HttpRejected),
    /// A view process was forked.
    ProcessSpawned(ProcessSpawned),
    /// A view process ended.
    ProcessExited(ProcessExited),
    /// A view process was retired on purpose.
    ProcessRetired(ProcessRetired),
    /// The live view process cap and the measured cost per view.
    ProcessCap(ProcessCap),
    /// A view process held CPU no flow was charged for, past its cap (ADR-0018 point 7).
    ProcessUnowned(ProcessUnowned),
    /// A child process printed a line.
    AppOutput(AppOutput),
    /// The server started a phase of its startup.
    Boot(Lifecycle),
    /// The server is serving.
    Ready(Lifecycle),
    /// The server is shutting down, or has finished draining.
    Shutdown(Lifecycle),
    /// The manifest is usable but has a problem worth reporting.
    ManifestWarning(ManifestWarning),
    /// What the entrypoint resolved to, at boot (§8.1 `runtime`).
    Runtime(Runtime),
    /// `blastit dev` reloaded views after a save: every view together, or only the
    /// views a Vite module reached (`hot`, `ADR-0014`).
    DevReload(DevReload),
    /// `blastit dev` could not watch anything at boot and serves without live
    /// reload (`ADR-0014`).
    DevReloadUnavailable(DevReloadUnavailable),
    /// `blastit dev` started a save's Python load check, and says so before the check
    /// waits on the app (`reload.check`, `info`).
    ReloadCheck(ReloadCheck),
    /// `blastit dev` started live reload and marked this many directories
    /// (§4.7 `reload`).
    Reload(ReloadBoot),
    /// Blastit refused its own boot before anything served: a port another process holds,
    /// an `entrypoint node` file that is not there (`init.refused`, `error`, `#650`).
    InitRefused(InitRefused),
}

impl EventKind {
    /// The `event` name used in both formats.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Request(_) => "request",
            Self::WebSocket(_) => "websocket",
            Self::SqlDenied(_) => "sql.denied",
            Self::PgRefused(_) => "pg.refused",
            Self::HttpRejected(_) => "http.rejected",
            Self::ProcessSpawned(_) => "process.spawned",
            Self::ProcessExited(_) => "process.exited",
            Self::ProcessRetired(_) => "process.retired",
            Self::ProcessCap(_) => "process.cap",
            Self::ProcessUnowned(_) => "process.unowned",
            Self::AppOutput(_) => "app.output",
            Self::Boot(_) => "boot",
            Self::Ready(_) => "ready",
            Self::Shutdown(_) => "shutdown",
            Self::ManifestWarning(_) => "manifest.warning",
            Self::Runtime(_) => "runtime",
            Self::DevReload(_) => "dev.reload",
            Self::DevReloadUnavailable(_) => "dev.reload.unavailable",
            Self::ReloadCheck(_) => "reload.check",
            Self::Reload(_) => "reload",
            Self::InitRefused(_) => "init.refused",
        }
    }

    /// The level from §8.1's `Level` column, used by [`Event::new`] and
    /// [`Event::now`].
    pub fn default_level(&self) -> Level {
        match self {
            Self::Request(info) => {
                if info.status >= 500 {
                    Level::Warn
                } else {
                    Level::Info
                }
            }
            Self::SqlDenied(_)
            | Self::PgRefused(_)
            | Self::ManifestWarning(_)
            | Self::DevReloadUnavailable(_) => Level::Warn,
            Self::InitRefused(_) => Level::Error,
            Self::AppOutput(output) => match output.stream {
                Stream::Stdout => Level::Info,
                Stream::Stderr => Level::Warn,
            },
            Self::ProcessExited(info) => {
                if info.exit.is_crash() {
                    Level::Warn
                } else {
                    Level::Info
                }
            }
            Self::ProcessUnowned(_) => Level::Warn,
            Self::WebSocket(_)
            | Self::HttpRejected(_)
            | Self::ProcessSpawned(_)
            | Self::ProcessRetired(_)
            | Self::ProcessCap(_)
            | Self::Boot(_)
            | Self::Ready(_)
            | Self::Shutdown(_)
            | Self::Runtime(_)
            | Self::DevReload(_)
            | Self::Reload(_)
            | Self::ReloadCheck(_) => Level::Info,
        }
    }
}

/// One event: the fields common to every event, plus its kind.
///
/// Built with [`Event::at`], [`Event::now`] or [`Event::new`] and the `with_*`
/// builders.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    ts: OffsetDateTime,
    level: Level,
    component: Component,
    route: Option<String>,
    request_id: Option<String>,
    kind: EventKind,
    truncated: Vec<&'static str>,
}

impl Event {
    /// An event at `ts`, with the level from [`EventKind::default_level`].
    pub fn at(ts: OffsetDateTime, component: Component, kind: EventKind) -> Self {
        Self {
            ts,
            level: kind.default_level(),
            component,
            route: None,
            request_id: None,
            kind,
            truncated: Vec::new(),
        }
    }

    /// An event at the current time, with the level from
    /// [`EventKind::default_level`].
    pub fn now(component: Component, kind: EventKind) -> Self {
        Self::at(OffsetDateTime::now_utc(), component, kind)
    }

    /// Same as [`Event::now`].
    pub fn new(component: Component, kind: EventKind) -> Self {
        Self::now(component, kind)
    }

    /// When the event happened, in UTC.
    pub fn ts(&self) -> OffsetDateTime {
        self.ts
    }

    /// Severity, normally [`EventKind::default_level`].
    pub fn level(&self) -> Level {
        self.level
    }

    /// The component that emitted the event.
    pub fn component(&self) -> Component {
        self.component
    }

    /// The route the event belongs to, when it applies.
    pub fn route(&self) -> Option<&str> {
        self.route.as_deref()
    }

    /// The request id, when it applies. dbproxy never has one (§8.1).
    pub fn request_id(&self) -> Option<&str> {
        self.request_id.as_deref()
    }

    /// What the event is about.
    pub fn kind(&self) -> &EventKind {
        &self.kind
    }

    /// Fields the caller already shortened before building this event.
    ///
    /// The JSON encoder copies these into `truncated`; it never adds them
    /// itself. [`split_app_output`] uses this to report a shared `route` or
    /// `request_id` that it cut once instead of carrying a copy in every part.
    pub fn truncated_fields(&self) -> &[&'static str] {
        &self.truncated
    }

    /// Overrides the level chosen by [`EventKind::default_level`].
    #[must_use]
    pub fn with_level(mut self, level: Level) -> Self {
        self.level = level;
        self
    }

    /// Sets the route the event belongs to.
    #[must_use]
    pub fn with_route(mut self, route: impl Into<String>) -> Self {
        self.route = Some(route.into());
        self
    }

    /// Sets the request id.
    #[must_use]
    pub fn with_request_id(mut self, request_id: impl Into<String>) -> Self {
        self.request_id = Some(request_id.into());
        self
    }

    /// Declares fields this event already had shortened, using their JSON key
    /// names. They are reported in `truncated` even when the event fits.
    #[must_use]
    pub fn with_truncated<I: IntoIterator<Item = &'static str>>(mut self, fields: I) -> Self {
        for field in fields {
            if !self.truncated.contains(&field) {
                self.truncated.push(field);
            }
        }
        self
    }
}

/// `14:02:11.384`, in UTC.
pub(crate) fn format_clock_time(ts: OffsetDateTime) -> String {
    let ts = ts.to_offset(UtcOffset::UTC);
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        ts.hour(),
        ts.minute(),
        ts.second(),
        ts.millisecond()
    )
}

/// The largest length at or below `max` that does not split a character.
pub(crate) fn floor_boundary(text: &str, max: usize) -> usize {
    if max >= text.len() {
        return text.len();
    }
    let mut index = max;
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}
