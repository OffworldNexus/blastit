//! Decoding one JSON line back into an [`Event`]: the kind-by-kind field
//! mapping that is the inverse of the encoder.

use serde_json::{Map, Value};

use crate::{
    AppOutput, DevReload, DevReloadUnavailable, Event, EventKind, ExitKind, HttpRejected, Level,
    Lifecycle, ManifestWarning, PermissionCause, PgRefused, ProcessCap, ProcessExited,
    ProcessRetired, ProcessSpawned, ProcessUnowned, ReloadBoot, ReloadCheck, RequestInfo,
    RetireReason, Runtime, SqlDenied, WebSocketOpen,
};

use super::read::{
    flag, number_f64, number_u16, number_u32, number_u64, optional_f64, optional_flag,
    optional_i32, optional_lists, optional_strings, optional_strings_map, optional_text,
    optional_u32, optional_u64, parse_component, parse_outcome, parse_pg_refuse_reason,
    parse_reject_reason, parse_reload_reason, parse_sql_kind, parse_stream, parse_timestamp,
    parse_unowned_action, string_array, text,
};

/// Parse one JSON line back into an [`Event`], or `None` when it is not a line
/// this build's [`crate::encode_json`] could have written.
///
/// The inverse of the encoder, for the two things a forwarded line is used for:
/// the pretty rendering (§8.1's human form is written once, by
/// [`crate::encode_pretty`]) and anything else that wants the *event* rather
/// than its JSON. A line that does not decode — not JSON, not an object, an
/// unknown `event` name, a missing member, a member of the wrong type — is
/// [`None`] rather than a guess: a caller that has such a line says so in its
/// own words, and never invents a field.
///
/// `truncated` is the encoder's bookkeeping, and is not rebuilt: a decoded
/// event has no fields *it* shortened, and the strings it carries are the ones
/// the line holds.
pub fn decode_json(line: &str) -> Option<Event> {
    let value: Value = serde_json::from_str(line).ok()?;
    let object = value.as_object()?;

    let ts = parse_timestamp(text(object, "ts")?)?;
    let level = text(object, "level")?.parse::<Level>().ok()?;
    let component = parse_component(text(object, "component")?)?;
    // `route` is null on a request that matched nothing, and absent elsewhere.
    let route = optional_text(object, "route")?;
    let request_id = optional_text(object, "request_id")?;
    let kind = decode_kind(text(object, "event")?, object)?;

    let mut event = Event::at(ts, component, kind).with_level(level);
    if let Some(route) = route {
        event = event.with_route(route);
    }
    if let Some(request_id) = request_id {
        event = event.with_request_id(request_id);
    }
    Some(event)
}

/// The event kind named by the line's `event` member.
fn decode_kind(name: &str, object: &Map<String, Value>) -> Option<EventKind> {
    let kind = match name {
        "request" => {
            let mut info = RequestInfo::from_target(text(object, "method")?, text(object, "path")?);
            if let Some(rule) = optional_u32(object, "rule")? {
                info = info.with_rule(rule);
            }
            info = info
                .with_status(number_u16(object, "status")?)
                .with_outcome(parse_outcome(text(object, "outcome")?)?)
                .with_timings(
                    number_f64(object, "queued_ms")?,
                    number_f64(object, "duration_ms")?,
                )
                .with_bytes(
                    number_u64(object, "bytes_in")?,
                    number_u64(object, "bytes_out")?,
                )
                .with_cost(
                    number_u64(object, "cost_ns")?,
                    optional_u64(object, "cpu_ns")?,
                )
                .with_remote_addr(text(object, "remote_addr")?);
            EventKind::Request(info)
        }
        "websocket" => EventKind::WebSocket(WebSocketOpen::from_target(
            text(object, "method")?,
            text(object, "path")?,
        )),
        "sql.denied" => {
            let denial = SqlDenied::new(
                number_u32(object, "pid")?,
                text(object, "proxy")?,
                parse_sql_kind(text(object, "kind")?),
                text(object, "sql")?,
                text(object, "sqlstate")?,
                flag(object, "in_transaction")?,
            );
            match optional_text(object, "reason")? {
                Some(reason) => EventKind::SqlDenied(denial.with_reason(reason)),
                None => EventKind::SqlDenied(denial),
            }
        }
        "init.refused" => EventKind::InitRefused(crate::InitRefused::new(
            text(object, "message")?,
            optional_i32(object, "os_error")?,
        )),
        "pg.refused" => EventKind::PgRefused(PgRefused::new(
            text(object, "proxy")?,
            parse_pg_refuse_reason(text(object, "reason")?),
        )),
        "http.rejected" => EventKind::HttpRejected(HttpRejected::new(
            text(object, "remote_addr")?,
            number_u16(object, "status")?,
            parse_reject_reason(text(object, "reason")?),
        )),
        "process.spawned" => EventKind::ProcessSpawned(ProcessSpawned::new(
            number_u32(object, "pid")?,
            number_u32(object, "uid")?,
            number_f64(object, "fork_ms")?,
        )),
        "process.exited" => {
            // `status` or `signal` (§8.1), or neither for a view init retired and killed.
            let exit = match (
                optional_i32(object, "status")?,
                optional_i32(object, "signal")?,
            ) {
                (Some(status), None) => Some(ExitKind::Status(status)),
                (None, Some(signal)) => Some(ExitKind::Signal(signal)),
                (None, None) => None,
                _ => return None,
            };
            let retired = optional_text(object, "reason")?.map(RetireReason::parse);
            if exit.is_none() && retired.is_none() {
                return None;
            }
            EventKind::ProcessExited(ProcessExited {
                pid: number_u32(object, "pid")?,
                uid: number_u32(object, "uid")?,
                exit,
                retired,
            })
        }
        "process.retired" => EventKind::ProcessRetired(ProcessRetired::new(
            number_u32(object, "pid")?,
            number_u32(object, "uid")?,
            RetireReason::parse(text(object, "reason")?),
        )),
        "process.cap" => EventKind::ProcessCap(ProcessCap::new(
            number_u64(object, "estimate_bytes")?,
            number_u32(object, "cap")?,
        )),
        "process.unowned" => EventKind::ProcessUnowned(ProcessUnowned::new(
            number_u32(object, "pid")?,
            number_u64(object, "unowned_ns")?,
            number_u64(object, "cap_ns")?,
            parse_unowned_action(text(object, "action")?)?,
        )),
        "app.output" => {
            let output = AppOutput::new(
                parse_stream(text(object, "stream")?)?,
                text(object, "line")?,
            )
            .with_part(number_u32(object, "part")?, number_u32(object, "parts")?)
            .ok()?;
            EventKind::AppOutput(output)
        }
        "boot" => EventKind::Boot(decode_lifecycle(object)?),
        "ready" => EventKind::Ready(decode_lifecycle(object)?),
        "shutdown" => EventKind::Shutdown(decode_lifecycle(object)?),
        "manifest.warning" => {
            EventKind::ManifestWarning(ManifestWarning::new(text(object, "message")?))
        }
        "reload.check" => EventKind::ReloadCheck(ReloadCheck::new(text(object, "message")?)),
        "runtime" => EventKind::Runtime(decode_runtime(object)?),
        "dev.reload" => EventKind::DevReload(DevReload::new(
            string_array(object, "routes")?,
            string_array(object, "files")?,
            parse_reload_reason(text(object, "reason")?)?,
        )),
        "dev.reload.unavailable" => {
            let unavailable =
                DevReloadUnavailable::new(text(object, "errno")?, text(object, "filesystem")?);
            // Member presence is the signal: an absent `cause` is "none shown",
            // and a `null` or non-string one is not a line this crate wrote.
            let unavailable = match object.get("cause") {
                None => unavailable,
                Some(word) => unavailable.with_cause(PermissionCause::parse(word.as_str()?)?)?,
            };
            EventKind::DevReloadUnavailable(unavailable)
        }
        "reload" => EventKind::Reload(ReloadBoot::new(number_u32(object, "directories")?)),
        _ => return None,
    };
    Some(kind)
}

/// A `runtime` line: the entrypoint it names decides which fields it has.
///
/// An entrypoint outside the frozen three words, or a required field missing,
/// makes the line undecodable rather than inventing a runtime. `php_ini` is
/// nullable, and absent reads as `None` for a line written before the field
/// existed — never as a path.
fn decode_runtime(object: &Map<String, Value>) -> Option<Runtime> {
    Some(match text(object, "entrypoint")? {
        "php" => Runtime::php(
            text(object, "version")?,
            text(object, "libphp")?,
            optional_text(object, "php_ini")?.map(str::to_owned),
        ),
        "python" => Runtime::python(text(object, "version")?, text(object, "environment")?),
        "node" => Runtime::node(text(object, "version")?, text(object, "binary")?),
        "static" => Runtime::Static,
        _ => return None,
    })
}

/// The lifecycle fields of a `boot`, `ready` or `shutdown` line.
fn decode_lifecycle(object: &Map<String, Value>) -> Option<Lifecycle> {
    let mut lifecycle = Lifecycle::default();
    if let Some(stage) = optional_text(object, "stage")? {
        lifecycle = lifecycle.with_stage(stage);
    }
    if let Some(routes) = optional_u32(object, "routes")? {
        lifecycle = lifecycle.with_routes(routes);
    }
    if let Some(workers) = optional_u32(object, "workers")? {
        lifecycle = lifecycle.with_workers(workers);
    }
    if let Some(duration_ms) = optional_f64(object, "duration_ms")? {
        lifecycle = lifecycle.with_duration_ms(duration_ms);
    }
    if let Some(seccomp) = optional_flag(object, "seccomp")? {
        lifecycle = lifecycle.with_seccomp(seccomp);
    }
    if let Some(privilege) = optional_text(object, "privilege")? {
        lifecycle = lifecycle.with_privilege(privilege);
    }
    if let Some(build) = optional_text(object, "build")? {
        lifecycle = lifecycle.with_build(build);
    }
    if let Some(bounding_set) = optional_text(object, "bounding_set")? {
        lifecycle = lifecycle.with_bounding_set(bounding_set == "dropped");
    }
    for capability in optional_strings(object, "capabilities")? {
        lifecycle = lifecycle.with_capability(capability);
    }
    if let Some(immortalize) = optional_text(object, "immortalize")? {
        lifecycle = lifecycle.with_immortalize(immortalize == "on");
    }
    if let Some(reason) = optional_text(object, "immortalize_reason")? {
        lifecycle = lifecycle.with_immortalize_reason(reason);
    }
    if let Some(immortalized) = optional_u64(object, "immortalized")? {
        lifecycle = lifecycle.with_immortalized(immortalized);
    }
    if let Some(immortalize_ms) = optional_f64(object, "immortalize_ms")? {
        lifecycle = lifecycle.with_immortalize_ms(immortalize_ms);
    }
    if let Some(mem_total) = optional_u64(object, "mem_total")? {
        lifecycle = lifecycle.with_mem_total(mem_total);
    }
    if let Some(mem_used) = optional_u64(object, "mem_used")? {
        lifecycle = lifecycle.with_mem_used(mem_used);
    }
    if let Some(cap) = optional_u32(object, "max_view_processes")? {
        lifecycle = lifecycle.with_max_view_processes(cap);
    }
    for (proxy, names) in optional_lists(object, "outputs")? {
        for name in names {
            lifecycle = lifecycle.with_output(proxy.as_str(), name);
        }
    }
    if let Some(preset) = optional_text(object, "preset")? {
        lifecycle = lifecycle.with_preset(preset);
    }
    for (name, value) in optional_strings_map(object, "preset_settings")? {
        lifecycle = lifecycle.with_preset_setting(name.as_str(), value.as_str());
    }
    for name in optional_strings(object, "preset_overridden")? {
        lifecycle = lifecycle.with_preset_override(name);
    }
    Some(lifecycle)
}
