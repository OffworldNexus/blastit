//! Turning a request target into a routing decision, and queueing a waiting request (§2.4, §6).

#[cfg(feature = "static")]
use super::mounts::MountHead;
use super::mounts::Resolution;
use super::*;

impl Scheduler {
    /// Turns the request target into a routing decision (§2.4, §6).
    pub(super) fn resolve(&self, head: &ReqHeadView<'_>) -> Resolution {
        let path = path_of_target(head.target());
        let Some(decoded) = percent_decode(path) else {
            return Resolution::Bad;
        };
        if !decoded.starts_with(b"/") {
            return Resolution::Bad;
        }
        // NUL and the C0 controls cannot be routed on (and must never reach an
        // event), so they are a `400` like any other unusable target.
        if decoded.iter().any(|byte| is_control_byte(*byte)) {
            return Resolution::Bad;
        }
        let Ok(path) = std::str::from_utf8(&decoded) else {
            return Resolution::Bad;
        };
        // An unrouted request reports the path exactly as decoded, before any
        // mount prefix is stripped: that is what the client asked for.
        let request_path = path.to_string();
        let Ok(method) = std::str::from_utf8(head.method()) else {
            return Resolution::Bad;
        };
        // Only a GET or a HEAD is a health check; anything else is a request
        // the app may well want to see (§2.4).
        if path == self.cfg.health_path && (method == "GET" || method == "HEAD") {
            return Resolution::Health;
        }
        let path = match self.script_name.as_deref() {
            Some(prefix) => match strip_script_name(path, prefix) {
                Some(rest) => rest,
                None => {
                    return Resolution::Unrouted {
                        path: request_path,
                        #[cfg(feature = "static")]
                        mount: None,
                    };
                }
            },
            None => path,
        };
        // §9.2 step 0: the decode and the path-shape refusal, plus the dotfile
        // and PHP-source rules, all run on the **full** path before the prefix
        // is stripped, so a mount can neither hide a refusal nor manufacture
        // one. They only apply when a mount claims the path: an app is free to
        // serve a dotfile of its own.
        #[cfg(feature = "static")]
        let mount = match self.mounts.lookup(path) {
            None => None,
            Some(found) => {
                let Ok(parts) = segments(path) else {
                    return Resolution::MountRefused;
                };
                if is_dotfile(&parts) {
                    return Resolution::Hidden;
                }
                if parts.last().is_some_and(|segment| is_php_source(segment)) {
                    return Resolution::Hidden;
                }
                let below = segments(&self.cfg.mounts[found.mount].prefix)
                    .map(|prefix| prefix.len())
                    .unwrap_or(0);
                let relative = parts.get(below..).unwrap_or_default();
                Some(MountHead {
                    mount: found.mount,
                    segments: relative.iter().map(|part| (*part).to_string()).collect(),
                })
            }
        };
        match self.table.route(method, path) {
            Some(matched) => Resolution::Routed {
                route: matched.route,
                rule: u32::try_from(matched.rule).unwrap_or(u32::MAX),
                path_info: path.to_string(),
                #[cfg(feature = "static")]
                mount,
            },
            None => {
                // §9.2 step 4: a path a view's pattern matched but whose method
                // no view declared is a `405`, not an unrouted `404`.
                if let Some(allow) = self.table.methods_for(path) {
                    return Resolution::MethodNotAllowed {
                        allow: allow.join(", "),
                    };
                }
                Resolution::Unrouted {
                    path: request_path,
                    #[cfg(feature = "static")]
                    mount,
                }
            }
        }
    }

    /// Puts a request in the admission queue: at the back of the FIFO, or into
    /// its flow (D5).
    pub(super) fn enqueue(&mut self, stream_id: u32) {
        let now = Instant::now();
        let route = self
            .requests
            .get(&stream_id)
            .and_then(|request| request.route)
            .and_then(|route| u32::try_from(route).ok())
            .unwrap_or(u32::MAX);
        let flow = self
            .requests
            .get(&stream_id)
            .and_then(|request| request.flow);
        if let Some(request) = self.requests.get_mut(&stream_id) {
            request.queued_since = Some(now);
        }
        self.queue.push(stream_id, route, flow, now);
    }
}
