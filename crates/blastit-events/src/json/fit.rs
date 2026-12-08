//! Bounding one encoded line to [`crate::MAX_EVENT_BYTES`]: dropping whole
//! `dev.reload` entries, cutting the longest string, and dropping whole
//! lifecycle members, each recorded in `truncated`.

use crate::{
    Event, EventKind, PgRefuseReason, RejectReason, RetireReason, Runtime, SqlKind, floor_boundary,
};

/// Every string in `event` that may be shortened, in encode order.
fn string_slots(event: &mut Event) -> Vec<(&'static str, &mut String)> {
    let mut slots: Vec<(&'static str, &mut String)> = Vec::new();
    if let Some(route) = event.route.as_mut() {
        slots.push(("route", route));
    }
    if let Some(request_id) = event.request_id.as_mut() {
        slots.push(("request_id", request_id));
    }
    match &mut event.kind {
        EventKind::Request(info) => {
            slots.push(("method", &mut info.method));
            slots.push(("path", &mut info.path));
            slots.push(("remote_addr", &mut info.remote_addr));
        }
        EventKind::WebSocket(info) => {
            slots.push(("method", &mut info.method));
            slots.push(("path", &mut info.path));
        }
        EventKind::SqlDenied(info) => {
            slots.push(("proxy", &mut info.proxy));
            slots.push(("reason", &mut info.reason));
            slots.push(("sqlstate", &mut info.sqlstate));
            slots.push(("sql", &mut info.sql));
            if let SqlKind::Other(kind) = &mut info.kind {
                slots.push(("kind", kind));
            }
        }
        EventKind::PgRefused(info) => {
            slots.push(("proxy", &mut info.proxy));
            if let PgRefuseReason::Other(reason) = &mut info.reason {
                slots.push(("reason", reason));
            }
        }
        EventKind::HttpRejected(info) => {
            slots.push(("remote_addr", &mut info.remote_addr));
            if let RejectReason::Other(reason) = &mut info.reason {
                slots.push(("reason", reason));
            }
        }
        EventKind::ProcessRetired(info) => {
            if let RetireReason::Other(reason) = &mut info.reason {
                slots.push(("reason", reason));
            }
        }
        EventKind::AppOutput(output) => {
            slots.push(("line", &mut output.line));
        }
        EventKind::Boot(lifecycle)
        | EventKind::Ready(lifecycle)
        | EventKind::Shutdown(lifecycle) => {
            if let Some(stage) = lifecycle.stage.as_mut() {
                slots.push(("stage", stage));
            }
            if let Some(build) = lifecycle.build.as_mut() {
                slots.push(("build", build));
            }
            if let Some(reason) = lifecycle.immortalize_reason.as_mut() {
                slots.push(("immortalize_reason", reason));
            }
            if let Some(preset) = lifecycle.preset.as_mut() {
                slots.push(("preset", preset));
            }
            // The preset's own values, and the names it was overridden for.
            // Presets are blastit's own tables, so these cannot grow with the
            // environment — but a value that is long enough to matter is cut
            // like any other string, so the line limit holds here too.
            for value in lifecycle.preset_settings.values_mut() {
                slots.push(("preset_settings", value));
            }
            for name in &mut lifecycle.preset_overridden {
                slots.push(("preset_overridden", name));
            }
        }
        EventKind::ManifestWarning(info) => {
            slots.push(("message", &mut info.message));
        }
        EventKind::InitRefused(info) => {
            slots.push(("message", &mut info.message));
        }
        EventKind::ReloadCheck(info) => {
            slots.push(("message", &mut info.message));
        }
        EventKind::Runtime(info) => match info {
            Runtime::Php(php) => {
                slots.push(("version", &mut php.version));
                slots.push(("libphp", &mut php.libphp));
                if let Some(path) = php.php_ini.as_mut() {
                    slots.push(("php_ini", path));
                }
            }
            Runtime::Python(py) => {
                slots.push(("version", &mut py.version));
                slots.push(("environment", &mut py.environment));
            }
            Runtime::Node(node) => {
                slots.push(("version", &mut node.version));
                slots.push(("binary", &mut node.binary));
            }
            // `static` carries one fixed word and nothing else.
            Runtime::Static => {}
        },
        // `dev.reload`'s only variable-size fields are its arrays, which are cut
        // whole by `drop_reload_entry` before any string is touched; its
        // `reason` is a fixed word.
        EventKind::DevReload(_) => {}
        // `cause` is a fixed word, so it needs no slot here.
        EventKind::DevReloadUnavailable(info) => {
            slots.push(("errno", &mut info.errno));
            slots.push(("filesystem", &mut info.filesystem));
        }
        // The boot line carries one integer and no string that can grow.
        EventKind::Reload(_) => {}
        EventKind::ProcessSpawned(_)
        | EventKind::ProcessExited(_)
        | EventKind::ProcessCap(_)
        | EventKind::ProcessUnowned(_) => {}
    }
    slots
}

/// Drop one whole `dev.reload` entry from the tail, recording the array's name
/// in `truncated`. Returns `false` when both arrays are empty.
///
/// Files go first, then routes: the reason and the route set serving after the
/// reload are the more useful half of the event, and a README-length path list
/// is what actually forces the cut in practice. Whole entries only, so a reader
/// never mistakes a sliced path for a file the app loaded.
pub(super) fn drop_reload_entry(event: &mut Event, truncated: &mut Vec<&'static str>) -> bool {
    let EventKind::DevReload(info) = &mut event.kind else {
        return false;
    };

    if info.files.pop().is_some() {
        mark(truncated, "files");
        return true;
    }
    if info.routes.pop().is_some() {
        mark(truncated, "routes");
        return true;
    }
    false
}

/// Cut at most `excess` raw bytes off the longest string, keeping its prefix.
///
/// Returns `false` when every string is already empty.
pub(super) fn cut_longest_string(
    event: &mut Event,
    excess: usize,
    truncated: &mut Vec<&'static str>,
) -> bool {
    let mut slots = string_slots(event);
    let mut longest: Option<usize> = None;
    for (index, (_, text)) in slots.iter().enumerate() {
        if text.is_empty() {
            continue;
        }
        let better = match longest {
            None => true,
            Some(best) => text.len() > slots[best].1.len(),
        };
        if better {
            longest = Some(index);
        }
    }
    let Some(index) = longest else {
        return false;
    };

    let (name, text) = slots.swap_remove(index);
    let keep = if excess >= text.len() {
        0
    } else {
        floor_boundary(text, text.len() - excess)
    };
    text.truncate(keep);
    if !truncated.contains(&name) {
        truncated.push(name);
    }
    true
}

/// Drop one whole proxy from the lifecycle `outputs` map, recording `outputs`
/// in `truncated`. Returns `false` when the map is empty.
///
/// Whole proxies only: a proxy's list of variable names is either complete or
/// gone, so a reader never sees a half-rendered set and mistakes it for the
/// app's real environment. The last key in `BTreeMap` order goes first, which
/// keeps the choice deterministic.
pub(super) fn drop_output_proxy(event: &mut Event, truncated: &mut Vec<&'static str>) -> bool {
    let (EventKind::Boot(lifecycle) | EventKind::Ready(lifecycle) | EventKind::Shutdown(lifecycle)) =
        &mut event.kind
    else {
        return false;
    };

    if lifecycle.outputs.pop_last().is_some() {
        mark(truncated, "outputs");
        return true;
    }
    false
}

/// Record that a structured field was cut, once.
fn mark(truncated: &mut Vec<&'static str>, name: &'static str) {
    if !truncated.contains(&name) {
        truncated.push(name);
    }
}

/// Drop one capability name from a lifecycle event, recording `capabilities` in
/// `truncated`. Returns `false` when the list is empty.
///
/// One name at a time, from the end: the list is a set of what the process
/// holds, so a reader who sees it cut knows it is not the whole story — which is
/// what `truncated` is for. Last first, so the choice is deterministic.
pub(super) fn drop_capability(event: &mut Event, truncated: &mut Vec<&'static str>) -> bool {
    let (EventKind::Boot(lifecycle) | EventKind::Ready(lifecycle) | EventKind::Shutdown(lifecycle)) =
        &mut event.kind
    else {
        return false;
    };

    if lifecycle.capabilities.pop().is_some() {
        mark(truncated, "capabilities");
        return true;
    }
    false
}
