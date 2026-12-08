//! The member writer: one event's members, in §8.1's order, written straight
//! into the line buffer with `serde_json`'s escaping.

use std::collections::BTreeMap;
use std::io::Write as _;

use time::{OffsetDateTime, UtcOffset};

use crate::{Event, EventKind, ExitKind, Lifecycle, Runtime};

/// The full encoder. `truncated` is appended as the last member when non-empty.
///
/// Writes straight into `out` with no per-field `String`: `serde_json` formats
/// and escapes each string and float into the buffer, `write!` formats the
/// integers, and the values a caller can pick only from a fixed set are written
/// as literals. That is what keeps a `request` event from allocating once per
/// field. The byte sequence is the one [`crate::encode_json`] documents.
pub(super) fn encode_into_with(out: &mut Vec<u8>, event: &Event, truncated: &[&'static str]) {
    out.push(b'{');
    push_timestamp_member(out, event.ts);
    push_str_member(out, "level", event.level.as_str());
    push_str_member(out, "event", event.kind.name());
    push_str_member(out, "component", event.component.as_str());
    match &event.route {
        Some(route) => push_str_member(out, "route", route),
        // §8.1: `route` is null on a request that matched nothing.
        None if matches!(event.kind, EventKind::Request(_)) => {
            push_raw_member(out, "route", b"null");
        }
        None => {}
    }
    if let Some(request_id) = &event.request_id {
        push_str_member(out, "request_id", request_id);
    }

    match &event.kind {
        EventKind::Request(info) => {
            push_str_member(out, "method", &info.method);
            push_str_member(out, "path", &info.path);
            if let Some(rule) = info.rule {
                push_u64_member(out, "rule", u64::from(rule));
            }
            push_u64_member(out, "status", u64::from(info.status));
            push_str_member(out, "outcome", info.outcome.as_str());
            push_f64_member(out, "queued_ms", info.queued_ms);
            push_f64_member(out, "duration_ms", info.duration_ms);
            push_u64_member(out, "bytes_in", info.bytes_in);
            push_u64_member(out, "bytes_out", info.bytes_out);
            push_u64_member(out, "cost_ns", info.cost_ns);
            match info.cpu_ns {
                Some(cpu_ns) => push_u64_member(out, "cpu_ns", cpu_ns),
                None => push_raw_member(out, "cpu_ns", b"null"),
            }
            push_str_member(out, "remote_addr", &info.remote_addr);
        }
        EventKind::WebSocket(info) => {
            push_str_member(out, "method", &info.method);
            push_str_member(out, "path", &info.path);
        }
        EventKind::SqlDenied(info) => {
            push_u64_member(out, "pid", u64::from(info.pid));
            push_str_member(out, "proxy", &info.proxy);
            push_str_member(out, "kind", info.kind.as_str());
            push_str_member(out, "reason", &info.reason);
            push_str_member(out, "sqlstate", &info.sqlstate);
            push_bool_member(out, "in_transaction", info.in_transaction);
            push_str_member(out, "sql", &info.sql);
        }
        EventKind::PgRefused(info) => {
            push_str_member(out, "proxy", &info.proxy);
            push_str_member(out, "reason", info.reason.as_str());
        }
        EventKind::HttpRejected(info) => {
            push_str_member(out, "remote_addr", &info.remote_addr);
            push_u64_member(out, "status", u64::from(info.status));
            push_str_member(out, "reason", info.reason.as_str());
        }
        EventKind::ProcessSpawned(info) => {
            push_u64_member(out, "pid", u64::from(info.pid));
            push_u64_member(out, "uid", u64::from(info.uid));
            push_f64_member(out, "fork_ms", info.fork_ms);
        }
        EventKind::ProcessExited(info) => {
            push_u64_member(out, "pid", u64::from(info.pid));
            push_u64_member(out, "uid", u64::from(info.uid));
            // `status` or `signal`, as the process ended on its own (§8.1). Neither
            // when only init's own `SIGKILL` ended a view it retired.
            match info.exit {
                Some(ExitKind::Status(status)) => {
                    push_i64_member(out, "status", i64::from(status));
                }
                Some(ExitKind::Signal(signal)) => {
                    push_i64_member(out, "signal", i64::from(signal));
                }
                None => {}
            }
            if let Some(reason) = &info.retired {
                push_str_member(out, "reason", reason.as_str());
            }
        }

        EventKind::ProcessRetired(info) => {
            push_u64_member(out, "pid", u64::from(info.pid));
            push_u64_member(out, "uid", u64::from(info.uid));
            push_str_member(out, "reason", info.reason.as_str());
        }
        EventKind::ProcessCap(info) => {
            push_u64_member(out, "estimate_bytes", info.estimate_bytes);
            push_u64_member(out, "cap", u64::from(info.cap));
        }
        EventKind::ProcessUnowned(info) => {
            push_u64_member(out, "pid", u64::from(info.pid));
            push_u64_member(out, "unowned_ns", info.unowned_ns);
            push_u64_member(out, "cap_ns", info.cap_ns);
            push_str_member(out, "action", info.action.as_str());
        }
        EventKind::AppOutput(output) => {
            push_str_member(out, "stream", output.stream.as_str());
            push_str_member(out, "line", &output.line);
            push_u64_member(out, "part", u64::from(output.part));
            push_u64_member(out, "parts", u64::from(output.parts));
        }
        EventKind::Boot(lifecycle) => {
            push_lifecycle(out, lifecycle, truncated, true);
        }
        EventKind::Ready(lifecycle) | EventKind::Shutdown(lifecycle) => {
            push_lifecycle(out, lifecycle, truncated, false);
        }
        EventKind::ManifestWarning(info) => {
            push_str_member(out, "message", &info.message);
        }
        EventKind::ReloadCheck(info) => {
            push_str_member(out, "message", &info.message);
        }
        EventKind::Runtime(info) => {
            // §8.1's `runtime` rows: the entrypoint, then only the fields that
            // row lists. `php_ini` is the one nullable field, written as `null`
            // when PHP opened no file — absent would read as "this build does
            // not know the field".
            match info {
                Runtime::Php(php) => {
                    push_str_member(out, "entrypoint", "php");
                    push_str_member(out, "version", &php.version);
                    push_str_member(out, "libphp", &php.libphp);
                    match &php.php_ini {
                        Some(path) => push_str_member(out, "php_ini", path),
                        None => push_raw_member(out, "php_ini", b"null"),
                    }
                }
                Runtime::Python(py) => {
                    push_str_member(out, "entrypoint", "python");
                    push_str_member(out, "version", &py.version);
                    push_str_member(out, "environment", &py.environment);
                }
                Runtime::Node(node) => {
                    push_str_member(out, "entrypoint", "node");
                    push_str_member(out, "version", &node.version);
                    push_str_member(out, "binary", &node.binary);
                }
                Runtime::Static => push_str_member(out, "entrypoint", "static"),
            }
        }
        EventKind::DevReload(info) => {
            // §4.9's order: `routes`, `files`, `reason`. Both arrays are always
            // written, empty when the lists are, so a reader never has to tell
            // "absent" from "nothing".
            begin_member(out, "routes");
            push_str_array(out, info.routes.iter().map(String::as_str));
            begin_member(out, "files");
            push_str_array(out, info.files.iter().map(String::as_str));
            push_str_member(out, "reason", info.reason.as_str());
        }
        EventKind::DevReloadUnavailable(info) => {
            push_str_member(out, "errno", &info.errno);
            push_str_member(out, "filesystem", &info.filesystem);
            // Omitted, never `null`, when no cause is shown.
            if let Some(cause) = info.cause {
                push_str_member(out, "cause", cause.as_str());
            }
        }
        EventKind::Reload(info) => {
            push_u64_member(out, "directories", u64::from(info.directories()));
        }
        EventKind::InitRefused(info) => {
            push_str_member(out, "message", &info.message);
            // Omitted, never `null`, when the refusal had no OS error behind it.
            if let Some(os_error) = info.os_error {
                push_i64_member(out, "os_error", i64::from(os_error));
            }
        }
    }

    if !truncated.is_empty() {
        begin_member(out, "truncated");
        push_str_array(out, truncated.iter().copied());
    }

    out.push(b'}');
}

/// The lifecycle fields, in the order §8.1 lists them.
///
/// `boot` writes `preset` even when there is none: a `boot` line with
/// `"preset":null` is a boot with no preset, which is a different statement from
/// a line that does not mention presets at all (E1).
fn push_lifecycle(
    out: &mut Vec<u8>,
    lifecycle: &Lifecycle,
    truncated: &[&'static str],
    boot: bool,
) {
    if let Some(stage) = &lifecycle.stage {
        push_str_member(out, "stage", stage);
    }
    if let Some(routes) = lifecycle.routes {
        push_u64_member(out, "routes", u64::from(routes));
    }
    if let Some(workers) = lifecycle.workers {
        push_u64_member(out, "workers", u64::from(workers));
    }
    if let Some(duration_ms) = lifecycle.duration_ms {
        push_f64_member(out, "duration_ms", duration_ms);
    }
    if let Some(seccomp) = lifecycle.seccomp {
        push_bool_member(out, "seccomp", seccomp);
    }
    if let Some(privilege) = &lifecycle.privilege {
        push_str_member(out, "privilege", privilege);
    }
    // R23: only the `preload` `boot` carries the build; every other lifecycle
    // event omits it entirely.
    if let Some(build) = &lifecycle.build {
        push_str_member(out, "build", build);
    }
    // D6/M1: whether the children's bounding set is emptied. Reported in both
    // modes, because it is a fact about the boot rather than about init's own
    // set.
    if let Some(dropped) = lifecycle.bounding_set {
        push_str_member(
            out,
            "bounding_set",
            if dropped { "dropped" } else { "kept" },
        );
    }
    // D6: the capabilities an unprivileged init holds. Absent in root mode,
    // where the set is the container's own (§10).
    if !lifecycle.capabilities.is_empty() || truncated.contains(&"capabilities") {
        begin_member(out, "capabilities");
        push_str_array(out, lifecycle.capabilities.iter().map(String::as_str));
    }
    if let Some(immortalize) = lifecycle.immortalize {
        push_str_member(out, "immortalize", if immortalize { "on" } else { "off" });
    }
    if let Some(reason) = &lifecycle.immortalize_reason {
        push_str_member(out, "immortalize_reason", reason);
    }
    if let Some(immortalized) = lifecycle.immortalized {
        push_u64_member(out, "immortalized", immortalized);
    }
    if let Some(immortalize_ms) = lifecycle.immortalize_ms {
        push_f64_member(out, "immortalize_ms", immortalize_ms);
    }
    if let Some(mem_total) = lifecycle.mem_total {
        push_u64_member(out, "mem_total", mem_total);
    }
    if let Some(mem_used) = lifecycle.mem_used {
        push_u64_member(out, "mem_used", mem_used);
    }
    if let Some(max_view_processes) = lifecycle.max_view_processes {
        push_u64_member(out, "max_view_processes", u64::from(max_view_processes));
    }
    // `outputs` is written even when it was emptied, so that a `truncated`
    // entry always refers to a member that is there.
    if !lifecycle.outputs.is_empty() || truncated.contains(&"outputs") {
        begin_member(out, "outputs");
        push_outputs(out, &lifecycle.outputs);
    }
    // E1: which preset is in force, what it supplied, and what an explicit
    // variable overrode. The values are the preset's own — blastit's
    // configuration, not the operator's — and the overridden settings are names
    // only.
    match &lifecycle.preset {
        Some(preset) => push_str_member(out, "preset", preset),
        None if boot => push_raw_member(out, "preset", b"null"),
        None => {}
    }
    if !lifecycle.preset_settings.is_empty() || truncated.contains(&"preset_settings") {
        begin_member(out, "preset_settings");
        push_settings(out, &lifecycle.preset_settings);
    }
    if !lifecycle.preset_overridden.is_empty() {
        begin_member(out, "preset_overridden");
        push_str_array(out, lifecycle.preset_overridden.iter().map(String::as_str));
    }
}

/// The presets' settings as a JSON object: variable name to the preset's value.
fn push_settings(out: &mut Vec<u8>, settings: &BTreeMap<String, String>) {
    out.push(b'{');
    for (index, (name, value)) in settings.iter().enumerate() {
        if index > 0 {
            out.push(b',');
        }
        put_str(out, name);
        out.push(b':');
        put_str(out, value);
    }
    out.push(b'}');
}

/// The lifecycle `outputs` map as a JSON object: proxy to variable-name list.
fn push_outputs(out: &mut Vec<u8>, outputs: &BTreeMap<String, Vec<String>>) {
    out.push(b'{');
    for (index, (proxy, names)) in outputs.iter().enumerate() {
        if index > 0 {
            out.push(b',');
        }
        put_str(out, proxy);
        out.push(b':');
        push_str_array(out, names.iter().map(String::as_str));
    }
    out.push(b'}');
}

/// A JSON array of strings, each escaped the way `serde_json` escapes one.
fn push_str_array<'a>(out: &mut Vec<u8>, items: impl Iterator<Item = &'a str>) {
    out.push(b'[');
    for (index, item) in items.enumerate() {
        if index > 0 {
            out.push(b',');
        }
        put_str(out, item);
    }
    out.push(b']');
}

/// Start a member: the separating comma, the key, and its colon.
fn begin_member(out: &mut Vec<u8>, key: &str) {
    if !out.ends_with(b"{") {
        out.push(b',');
    }
    put_str(out, key);
    out.push(b':');
}

/// Append the JSON string literal for `text`, with `serde_json`'s escaping.
///
/// `serde_json` owns the escaping rules, and writes straight into the buffer so
/// no per-field `String` is made; writing to a `Vec<u8>` cannot fail.
fn put_str(out: &mut Vec<u8>, text: &str) {
    let _ = serde_json::to_writer(&mut *out, text);
}

/// `"ts":"2026-10-25T14:02:11.384Z"`: the one spelling the stream uses.
///
/// Written digit by digit rather than through a formatter, which would allocate
/// a `String` per event for a line every event carries.
fn push_timestamp_member(out: &mut Vec<u8>, ts: OffsetDateTime) {
    let ts = ts.to_offset(UtcOffset::UTC);
    begin_member(out, "ts");
    let _ = write!(
        out,
        "\"{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z\"",
        ts.year(),
        u8::from(ts.month()),
        ts.day(),
        ts.hour(),
        ts.minute(),
        ts.second(),
        ts.millisecond()
    );
}

/// `"key":"text"`, a string member with `serde_json`'s escaping.
fn push_str_member(out: &mut Vec<u8>, key: &str, text: &str) {
    begin_member(out, key);
    put_str(out, text);
}

/// `"key":raw`, for a value that is already JSON: `null`, or a literal.
fn push_raw_member(out: &mut Vec<u8>, key: &str, raw: &[u8]) {
    begin_member(out, key);
    out.extend_from_slice(raw);
}

/// `"key":123`, an unsigned count or identifier.
fn push_u64_member(out: &mut Vec<u8>, key: &str, value: u64) {
    begin_member(out, key);
    let _ = write!(out, "{value}");
}

/// `"key":-1`, a signed value: an exit code or a signal.
fn push_i64_member(out: &mut Vec<u8>, key: &str, value: i64) {
    begin_member(out, key);
    let _ = write!(out, "{value}");
}

/// A JSON number for `value`, through `serde_json` so the spelling is the one
/// it writes for finite values and the `null` it writes for the rest.
fn push_f64_member(out: &mut Vec<u8>, key: &str, value: f64) {
    begin_member(out, key);
    let _ = serde_json::to_writer(&mut *out, &value);
}

/// `"key":true` or `"key":false`.
fn push_bool_member(out: &mut Vec<u8>, key: &str, value: bool) {
    begin_member(out, key);
    out.extend_from_slice(if value { b"true" } else { b"false" });
}
