//! The per-request CGI environment: [`Prepared`] turns one dispatched `REQ_HEAD`
//! and the route's configuration into the `RequestV1` the shim runs.

use std::ffi::CString;

use blastit_frame::ReqHead;
use blastit_php_sapi::ServerVars;
use blastit_php_sapi::abi::{RequestV1, ServerVarV1};

use super::config::PhpRuntimeConfig;

/// One request's `RequestV1` and the C strings it borrows.
pub(super) struct Prepared {
    entry: CString,
    document_root: CString,
    script_name: CString,
    request_uri: CString,
    query_string: Option<CString>,
    method: CString,
    content_type: Option<CString>,
    cookie: Option<CString>,
    /// Whether the request carries a body, which the head states as a
    /// `Content-Length` (a chunked body is forwarded with its exact length):
    /// the case in which `CONTENT_LENGTH` is registered.
    framed: bool,
    vars: ServerVars,
}

impl Prepared {
    /// Builds the request environment from `head` and the route's config.
    ///
    /// The CGI contract, pinned here so the three variables cannot disagree:
    /// `REQUEST_URI` is the target exactly as routed (query string included),
    /// `SCRIPT_NAME` is the route's mount point (`/` at the root), and
    /// `PATH_INFO` is the path with that mount point stripped at a segment
    /// boundary — `/app` + `/app/list` gives `SCRIPT_NAME=/app`,
    /// `PATH_INFO=/list`, and `/application` is left whole because it is not
    /// inside the mount.
    pub(super) fn new(cfg: &PhpRuntimeConfig, head: &ReqHead) -> Result<Self, String> {
        let target = String::from_utf8_lossy(&head.target);
        let (path, query) = match target.split_once('?') {
            Some((path, query)) => (path, Some(query)),
            None => (&target[..], None),
        };
        let script = script_name(cfg);
        let path_info = strip_mount(script, path);
        let mut vars = ServerVars::new();
        let insert = |vars: &mut ServerVars, name: &str, value: &str| {
            if let Err(err) = vars.insert(name, value) {
                return Err(format!("{name}: {err}"));
            }
            Ok(())
        };
        insert(
            &mut vars,
            "REQUEST_METHOD",
            &String::from_utf8_lossy(&head.method),
        )?;
        insert(&mut vars, "REQUEST_URI", &target)?;
        // `SCRIPT_FILENAME` is the route's entry, never a request-derived
        // path: this is the `php2shell` invariant in its positive form
        // (ADR-0010 §2).
        insert(&mut vars, "SCRIPT_FILENAME", &cfg.entry.to_string_lossy())?;
        insert(
            &mut vars,
            "DOCUMENT_ROOT",
            &cfg.document_root.to_string_lossy(),
        )?;
        insert(&mut vars, "SCRIPT_NAME", script)?;
        insert(&mut vars, "PATH_INFO", path_info)?;
        insert(&mut vars, "QUERY_STRING", query.unwrap_or(""))?;
        insert(&mut vars, "SERVER_PROTOCOL", "HTTP/1.1")?;
        insert(&mut vars, "GATEWAY_INTERFACE", "CGI/1.1")?;
        insert(&mut vars, "SERVER_NAME", &head.server_name)?;
        insert(&mut vars, "SERVER_PORT", &head.server_port.to_string())?;
        insert(&mut vars, "REMOTE_ADDR", &head.remote_addr)?;
        insert(
            &mut vars,
            "HTTPS",
            if matches!(head.scheme, blastit_frame::Scheme::Https) {
                "on"
            } else {
                "off"
            },
        )?;
        // CGI names the body's type unprefixed. `push_header` only makes `HTTP_*`
        // names, so `CONTENT_TYPE` is registered here; a value the list cannot
        // hold is dropped, as a header the list refuses is.
        if let Some(value) = header(head, b"content-type") {
            let _ = vars.insert("CONTENT_TYPE", &String::from_utf8_lossy(value));
        }
        for (name, value) in &head.headers {
            // `push_header` drops `Proxy:` (httpoxy) and anything that would
            // derive a reserved name; it can never make the boot fail.
            let _ = vars.push_header(
                &String::from_utf8_lossy(name),
                &String::from_utf8_lossy(value),
            );
        }
        Ok(Self {
            entry: c_string(&cfg.entry.to_string_lossy(), "entry")?,
            document_root: c_string(&cfg.document_root.to_string_lossy(), "document_root")?,
            script_name: c_string(script_name(cfg), "script_name")?,
            request_uri: c_string(&target, "request_uri")?,
            query_string: query
                .map(|query| c_string(query, "query_string"))
                .transpose()?,
            method: c_string(&String::from_utf8_lossy(&head.method), "method")?,
            content_type: header(head, b"content-type")
                .map(|value| c_string(&String::from_utf8_lossy(value), "content-type"))
                .transpose()?,
            cookie: header(head, b"cookie")
                .map(|value| c_string(&String::from_utf8_lossy(value), "cookie"))
                .transpose()?,
            framed: header(head, b"content-length").is_some(),
            vars,
        })
    }

    /// Registers `CONTENT_LENGTH` from the buffered body, once it is read.
    ///
    /// The body is buffered before PHP runs, so its length is the one a view can
    /// trust: the declared length, or for a chunked body the de-chunked byte
    /// count, which is also the length of `php://input`. A request that carries a
    /// body gets the value even when it is empty (`"0"`). A request with no body
    /// (a `GET`) gets no `CONTENT_LENGTH`, which is this worker's convention, not
    /// a claim about any other server's.
    pub(super) fn set_body_length(&mut self, len: usize) {
        if self.framed {
            let _ = self.vars.insert("CONTENT_LENGTH", &len.to_string());
        }
    }

    /// The `blastit_php_server_var_v1` array, borrowing `vars`'s strings.
    pub(super) fn entries(&self) -> Vec<ServerVarV1> {
        self.vars
            .iter()
            .map(|var| ServerVarV1 {
                name: var.name().as_ptr().cast(),
                name_len: var.name().len(),
                value: var.value().as_ptr().cast(),
                value_len: var.value().len(),
            })
            .collect()
    }

    /// The request the shim runs. Every pointer borrows `self`, `entries` or
    /// `body` for the call.
    pub(super) fn view<'a>(&'a self, entries: &'a [ServerVarV1], body: &'a [u8]) -> RequestV1 {
        RequestV1 {
            entry: self.entry.as_ptr(),
            document_root: self.document_root.as_ptr(),
            script_name: self.script_name.as_ptr(),
            request_uri: self.request_uri.as_ptr(),
            query_string: self
                .query_string
                .as_ref()
                .map_or(std::ptr::null(), |q| q.as_ptr()),
            request_method: self.method.as_ptr(),
            content_type: self
                .content_type
                .as_ref()
                .map_or(std::ptr::null(), |c| c.as_ptr()),
            content_length: i64::try_from(body.len()).unwrap_or(i64::MAX),
            cookie: self
                .cookie
                .as_ref()
                .map_or(std::ptr::null(), |c| c.as_ptr()),
            server_vars: entries.as_ptr(),
            server_var_count: entries.len(),
            body: if body.is_empty() {
                std::ptr::null()
            } else {
                body.as_ptr()
            },
            body_len: body.len(),
        }
    }
}

/// The mount point PHP sees as `SCRIPT_NAME`; `/` when mounted at the root.
fn script_name(cfg: &PhpRuntimeConfig) -> &str {
    if cfg.script_name.is_empty() {
        "/"
    } else {
        cfg.script_name.as_str()
    }
}

/// `path` with the mount point `script` stripped at a segment boundary.
///
/// `/app` matches `/app` (→ `/`) and `/app/list` (→ `/list`) but not
/// `/application`, which is not inside the mount and is returned unchanged. A
/// route mounted at `/` strips nothing. The same rule the WSGI view and the
/// scheduler's router apply, so `PATH_INFO` cannot mean two things.
fn strip_mount<'a>(script: &str, path: &'a str) -> &'a str {
    if script.is_empty() || script == "/" {
        return path;
    }
    let Some(rest) = path.strip_prefix(script) else {
        return path;
    };
    if rest.is_empty() {
        return "/";
    }
    if rest.starts_with('/') {
        return rest;
    }
    path
}

/// A header value, case-insensitively.
fn header<'a>(head: &'a ReqHead, name: &[u8]) -> Option<&'a [u8]> {
    head.headers
        .iter()
        .find(|(held, _)| held.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_slice())
}

/// A C string, naming the field in the refusal.
fn c_string(text: &str, what: &str) -> Result<CString, String> {
    CString::new(text).map_err(|_| format!("{what} holds a NUL byte"))
}
