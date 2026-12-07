//! Reading one JSON member, or one wire word, back into the model: the typed
//! accessors the decoder uses, and the name-to-variant tables it reverses.

use serde_json::{Map, Value};
use time::OffsetDateTime;

use crate::{
    Component, Outcome, PgRefuseReason, RejectReason, ReloadReason, RetireReason, SqlKind, Stream,
    UnownedAction,
};

/// A member of the object, whatever it is.
fn member<'a>(object: &'a Map<String, Value>, name: &str) -> Option<&'a Value> {
    object.get(name)
}

/// A member that must be a string.
pub(super) fn text<'a>(object: &'a Map<String, Value>, name: &str) -> Option<&'a str> {
    member(object, name)?.as_str()
}

/// A member that is a string, or absent, or `null`.
///
/// # Errors
///
/// `None` — "this is not a line the encoder wrote" — for anything else: a
/// `route` that is a number is not a route this crate ever wrote.
pub(super) fn optional_text<'a>(
    object: &'a Map<String, Value>,
    name: &str,
) -> Option<Option<&'a str>> {
    match member(object, name) {
        None | Some(Value::Null) => Some(None),
        Some(value) => Some(Some(value.as_str()?)),
    }
}

pub(super) fn number_u64(object: &Map<String, Value>, name: &str) -> Option<u64> {
    member(object, name)?.as_u64()
}

pub(super) fn number_u32(object: &Map<String, Value>, name: &str) -> Option<u32> {
    u32::try_from(number_u64(object, name)?).ok()
}

pub(super) fn number_u16(object: &Map<String, Value>, name: &str) -> Option<u16> {
    u16::try_from(number_u64(object, name)?).ok()
}

pub(super) fn number_f64(object: &Map<String, Value>, name: &str) -> Option<f64> {
    member(object, name)?.as_f64()
}

/// A member that is a number, or absent, or `null`.
pub(super) fn optional_u64(object: &Map<String, Value>, name: &str) -> Option<Option<u64>> {
    match member(object, name) {
        None | Some(Value::Null) => Some(None),
        Some(value) => Some(Some(value.as_u64()?)),
    }
}

pub(super) fn optional_u32(object: &Map<String, Value>, name: &str) -> Option<Option<u32>> {
    optional_u64(object, name).map(|value| value.and_then(|value| u32::try_from(value).ok()))
}

pub(super) fn optional_i32(object: &Map<String, Value>, name: &str) -> Option<Option<i32>> {
    match member(object, name) {
        None | Some(Value::Null) => Some(None),
        Some(value) => Some(Some(i32::try_from(value.as_i64()?).ok()?)),
    }
}

pub(super) fn optional_f64(object: &Map<String, Value>, name: &str) -> Option<Option<f64>> {
    match member(object, name) {
        None | Some(Value::Null) => Some(None),
        Some(value) => Some(Some(value.as_f64()?)),
    }
}

pub(super) fn flag(object: &Map<String, Value>, name: &str) -> Option<bool> {
    member(object, name)?.as_bool()
}

/// A member that is a boolean, or absent.
pub(super) fn optional_flag(object: &Map<String, Value>, name: &str) -> Option<Option<bool>> {
    match member(object, name) {
        None | Some(Value::Null) => Some(None),
        Some(value) => Some(Some(value.as_bool()?)),
    }
}

/// A member that is an array of strings, or absent.
pub(super) fn optional_strings(object: &Map<String, Value>, name: &str) -> Option<Vec<String>> {
    let Some(value) = member(object, name) else {
        return Some(Vec::new());
    };
    let array = value.as_array()?;
    let mut strings = Vec::with_capacity(array.len());
    for item in array {
        strings.push(item.as_str()?.to_string());
    }
    Some(strings)
}

/// A member that is an array of strings, required: the encoder always writes
/// both `dev.reload` arrays, so a missing one is not this build's line.
pub(super) fn string_array(object: &Map<String, Value>, name: &str) -> Option<Vec<String>> {
    let array = member(object, name)?.as_array()?;
    let mut strings = Vec::with_capacity(array.len());
    for item in array {
        strings.push(item.as_str()?.to_string());
    }
    Some(strings)
}

/// A member that is an object of strings, or absent.
pub(super) fn optional_strings_map(
    object: &Map<String, Value>,
    name: &str,
) -> Option<Vec<(String, String)>> {
    let Some(value) = member(object, name) else {
        return Some(Vec::new());
    };
    let map = value.as_object()?;
    let mut pairs = Vec::with_capacity(map.len());
    for (key, item) in map {
        pairs.push((key.clone(), item.as_str()?.to_string()));
    }
    Some(pairs)
}

/// A member that is an object of arrays of strings, or absent: the lifecycle
/// `outputs` map, proxy name to variable names.
pub(super) fn optional_lists(
    object: &Map<String, Value>,
    name: &str,
) -> Option<Vec<(String, Vec<String>)>> {
    let Some(value) = member(object, name) else {
        return Some(Vec::new());
    };
    let map = value.as_object()?;
    let mut lists = Vec::with_capacity(map.len());
    for (key, item) in map {
        let array = item.as_array()?;
        let mut names = Vec::with_capacity(array.len());
        for name in array {
            names.push(name.as_str()?.to_string());
        }
        lists.push((key.clone(), names));
    }
    Some(lists)
}

/// The vocabularies the encoder writes by name, read back.
pub(super) fn parse_component(text: &str) -> Option<Component> {
    Some(match text {
        "init" => Component::Init,
        "http" => Component::Http,
        "scheduler" => Component::Scheduler,
        "dbproxy" => Component::Dbproxy,
        "view" => Component::View,
        _ => return None,
    })
}

pub(super) fn parse_outcome(text: &str) -> Option<Outcome> {
    Some(match text {
        "ok" => Outcome::Ok,
        "unmatched" => Outcome::Unmatched,
        "queue_full" => Outcome::QueueFull,
        "queue_timeout" => Outcome::QueueTimeout,
        "timeout" => Outcome::Timeout,
        "view_died" => Outcome::ViewDied,
        "bailed" => Outcome::Bailed,
        "client_gone" => Outcome::ClientGone,
        "debt_cap" => Outcome::DebtCap,
        "websocket_backlog" => Outcome::WsBacklog,
        _ => return None,
    })
}

pub(super) fn parse_stream(text: &str) -> Option<Stream> {
    Some(match text {
        "stdout" => Stream::Stdout,
        "stderr" => Stream::Stderr,
        _ => return None,
    })
}

/// A `sql.denied` kind: anything that is not one of the four names is the
/// protocol's own word for it, which is what `Other` holds.
pub(super) fn parse_sql_kind(text: &str) -> SqlKind {
    match text {
        "query" => SqlKind::Query,
        "parse" => SqlKind::Parse,
        "function_call" => SqlKind::FunctionCall,
        "copy" => SqlKind::Copy,
        other => SqlKind::Other(other.to_string()),
    }
}

pub(super) fn parse_pg_refuse_reason(text: &str) -> PgRefuseReason {
    match text {
        "credentials_mismatch" => PgRefuseReason::CredentialsMismatch,
        "too_many_connections" => PgRefuseReason::TooManyConnections,
        "upstream_unreachable" => PgRefuseReason::UpstreamUnreachable,
        other => PgRefuseReason::Other(other.to_string()),
    }
}

pub(super) fn parse_reject_reason(text: &str) -> RejectReason {
    match text {
        "malformed_request" => RejectReason::MalformedRequest,
        "header_too_large" => RejectReason::HeaderTooLarge,
        "body_too_large" => RejectReason::BodyTooLarge,
        "upgrade_unsupported" => RejectReason::UpgradeUnsupported,
        other => RejectReason::Other(other.to_string()),
    }
}

/// The action word of `process.unowned`; `None` for a word this build does not
/// know, so the line is refused rather than guessed.
pub(super) fn parse_unowned_action(text: &str) -> Option<UnownedAction> {
    Some(match text {
        "recycled" => UnownedAction::Recycled,
        "warned" => UnownedAction::Warned,
        _ => return None,
    })
}

pub(super) fn parse_retire_reason(text: &str) -> RetireReason {
    match text {
        "idle" => RetireReason::Idle,
        "max_requests" => RetireReason::MaxRequests,
        "stuck_threads" => RetireReason::StuckThreads,
        "memory_pressure" => RetireReason::MemoryPressure,
        "lru_cap" => RetireReason::LruCap,
        "reload" => RetireReason::Reload,
        other => RetireReason::Other(other.to_string()),
    }
}

/// A `dev.reload` reason: a closed set, so a word outside it makes the line
/// undecodable rather than inventing a reason.
pub(super) fn parse_reload_reason(text: &str) -> Option<ReloadReason> {
    Some(match text {
        "loaded" => ReloadReason::Loaded,
        "preload" => ReloadReason::Preload,
        "blastfile" => ReloadReason::Blastfile,
        "overflow" => ReloadReason::Overflow,
        "hot" => ReloadReason::Hot,
        _ => return None,
    })
}

/// `2026-10-25T14:02:11.384Z`, the one spelling `format_timestamp` writes.
///
/// Parsed field by field rather than with `time`'s RFC 3339 parser: that one
/// lives behind a feature this crate does not need for anything else, and a
/// decoder that cannot read the encoder's own output is a decoder that does not
/// work.
pub(super) fn parse_timestamp(text: &str) -> Option<OffsetDateTime> {
    let (date, rest) = text.strip_suffix('Z')?.split_once('T')?;
    let (clock, millis) = rest.split_once('.')?;
    let mut date = date.split('-');
    let year: i32 = date.next()?.parse().ok()?;
    let month: u8 = date.next()?.parse().ok()?;
    let day: u8 = date.next()?.parse().ok()?;
    if date.next().is_some() {
        return None;
    }
    let mut clock = clock.split(':');
    let hour: u8 = clock.next()?.parse().ok()?;
    let minute: u8 = clock.next()?.parse().ok()?;
    let second: u8 = clock.next()?.parse().ok()?;
    if clock.next().is_some() {
        return None;
    }
    let millisecond: u16 = millis.parse().ok()?;
    let date =
        time::Date::from_calendar_date(year, time::Month::try_from(month).ok()?, day).ok()?;
    let clock = time::Time::from_hms_milli(hour, minute, second, millisecond).ok()?;
    Some(time::PrimitiveDateTime::new(date, clock).assume_utc())
}
