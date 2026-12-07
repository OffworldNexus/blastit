//! The startup banner (`docs/design/ma-lean-dx.md` §1.2): what `blastit dev`
//! prints once, before it binds, with one row per served view or mount.

use blastit_manifest::Manifest;

use super::exposure::euid;

/// The startup banner (`docs/design/ma-lean-dx.md` §1.2).
///
/// It is informational, printed once, before the server binds: never an event.
/// Line 1 names the address as something a terminal can click
/// (`http://127.0.0.1:8080`, `http://[::1]:8080` for IPv6 — a bare IPv6 address
/// in a URL has to be bracketed), with `[LEARN MODE]` when `--learn` is on. An
/// exposed non-loopback bind keeps the bare `host:port` form, because the point
/// there is which address the whole network reaches, not a link.
///
/// Then the honesty line, the components that run, and one aligned row per
/// served thing: `view  NAME  METHODS patterns` per declared route, plus a
/// `static  PREFIX  GET, HEAD  ROOT` row per mount (§9.5). `routes` and the
/// marks count are spelled in the singular when there is one (`1 route`,
/// `1 directory`).
pub fn banner(
    host: &std::net::IpAddr,
    port: u16,
    manifest: &Manifest,
    exposed: bool,
    learn: bool,
) -> String {
    let mut out = String::with_capacity(256);
    out.push_str("  blastit dev · single-uid simulation · ");
    out.push_str(&address(host, port, exposed));
    if exposed {
        out.push_str(&format!(" · uid {} (EXPOSED, no auth)", euid()));
    }
    if learn {
        out.push_str("  [LEARN MODE]");
    }
    out.push('\n');
    out.push_str("  Not a sandbox. Production `blastit` refuses to run like this.\n");
    let routes = manifest.routes().len();
    out.push_str(&format!(
        "  http · scheduler · dbproxy · {routes} {}\n",
        crate::check::plural(routes, "route")
    ));
    out.push_str(&serving_table(manifest));
    out
}

/// The banner's one row per served thing: a `view` per declared route and a
/// `static` row per mount, in three aligned columns.
///
/// A route with no method list answers every method the front end lets through
/// (the method rule in `docs/design/blastfile-dsl.md`), and the table says so in
/// words (`any method`), the same on every runtime: the manifest decides the
/// methods, not the view's language. A `static` mount is not a route (§9.5) — it
/// owns no uid and starts no process — but it answers requests, so a banner that
/// listed only views named a tree it was not serving. The columns are as wide as
/// their widest cell, so one route reads `  view  home  GET, HEAD  /` and a file
/// with mounts lines up under it.
fn serving_table(manifest: &Manifest) -> String {
    // (kind, name, methods, target)
    let mut rows: Vec<(String, String, String, String)> = Vec::new();
    for route in manifest.routes() {
        let methods = match route.methods() {
            Some(methods) => methods.join(", "),
            // A view with no method list answers every method the front end
            // lets through (`docs/design/blastfile-dsl.md`). `*` is a glob to a
            // newcomer, so the banner names it in words.
            None => "any method".to_string(),
        };
        rows.push((
            "view".to_string(),
            route.name().to_string(),
            methods,
            route.path().join(", "),
        ));
    }
    for mount in manifest.mounts() {
        // A mount answers `GET`/`HEAD` and nothing else (design §4.4), so the
        // row states the same two methods a `405` would.
        rows.push((
            "static".to_string(),
            mount.prefix.clone(),
            "GET, HEAD".to_string(),
            mount.policy.root.clone(),
        ));
    }
    // Column widths are counted in `char`s, not bytes: `format!` pads a `str` by
    // its characters, so a non-ASCII mount prefix (or a view name) would shift
    // every column after it if the width were `len()`.
    let kind_width = rows
        .iter()
        .map(|row| row.0.chars().count())
        .max()
        .unwrap_or(0)
        .max(4);
    let name_width = rows
        .iter()
        .map(|row| row.1.chars().count())
        .max()
        .unwrap_or(0);
    let method_width = rows
        .iter()
        .map(|row| row.2.chars().count())
        .max()
        .unwrap_or(0);
    let mut out = String::new();
    for (kind, name, methods, target) in rows {
        out.push_str(&format!(
            "  {kind:<kind_width$}  {name:<name_width$}  {methods:<method_width$}  {target}\n"
        ));
    }
    out
}

/// The address line 1 names: a clickable loopback URL, or the bare bind.
fn address(host: &std::net::IpAddr, port: u16, exposed: bool) -> String {
    match (exposed, host.is_ipv6()) {
        (false, false) => format!("http://{host}:{port}"),
        (false, true) => format!("http://[{host}]:{port}"),
        (true, true) => format!("[{host}]:{port}"),
        (true, false) => format!("{host}:{port}"),
    }
}
