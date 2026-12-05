//! The `dev --learn` collector (`R29`): the observation channel stage 1
//! drains, the per-run state, and the `Blastfile` edits a run proposes.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::os::fd::{AsFd, FromRawFd, OwnedFd, RawFd};
use std::path::Path;

use blastit_dbproxy::{ObsTarget, WireSqlObs};
use blastit_manifest::blastfile::{BlastfileEdits, ProposedGrant, ProposedView, apply_edits};
use blastit_manifest::edit::write_atomic;
use blastit_manifest::{Grant, Manifest, ProxyName};

use super::LEARN_FALLBACK_ROUTE;
use super::names::{name_and_pattern, print_summary};

/// One `dev --learn` observation channel (`R29`).
///
/// Per-route sockets in `<root>/views/<index>/` already identify the route on
/// dbproxy's side (`ListenerSpec.route`), so stage 1 only drains `obs_fd` (and
/// holds `_ctl` if an optional control descriptor was inherited).
#[derive(Debug)]
pub struct Learn {
    /// The read end of dbproxy's `obs_fd`.
    pub obs: OwnedFd,
    /// Optional inherited control socket end (`--dev-ctl-fd`), kept owned until
    /// shutdown when passed.
    _ctl: Option<OwnedFd>,
    /// The observations collected so far.
    pub run: LearnRun,
    /// Whether the observation pipe still has a writer.
    pub open: bool,
}

impl Learn {
    /// Adopts the inherited descriptor(s) and starts an observation run.
    ///
    /// # Errors
    ///
    /// [`std::io::Error`] when a descriptor cannot be switched to non-blocking.
    pub fn adopt(obs_fd: RawFd, ctl_fd: Option<RawFd>) -> io::Result<Self> {
        // SAFETY: stage 0 cleared `FD_CLOEXEC` on these descriptors and handed
        // them to this process; ownership is transferred here once.
        let obs = unsafe { adopt_fd(obs_fd)? };
        let ctl = match ctl_fd {
            Some(fd) => Some(unsafe { adopt_fd(fd)? }),
            None => None,
        };
        Ok(Self {
            obs,
            _ctl: ctl,
            run: LearnRun::new(),
            open: true,
        })
    }

    /// Reads everything the observation pipe holds, remembering its end.
    pub fn poll(&mut self) {
        if !self.open {
            return;
        }
        self.open = drain_until_closed(&self.obs, &mut self.run);
    }
}

/// One `dev --learn` run's collected state (`R29`).
///
/// The supervisor owns it: observations arrive on `obs_fd` as one JSON
/// [`WireSqlObs`] per line, and the scheduler's own `request` events name the
/// requests it could not route. [`LearnRun::finish`] turns both into
/// [`BlastfileEdits`] and one atomic write.
#[derive(Debug, Default)]
pub struct LearnRun {
    /// Every statement dbproxy observed, in order.
    observations: Vec<WireSqlObs>,
    /// The unrouted requests the scheduler served, `(method, path)`.
    unrouted: BTreeSet<(String, String)>,
    /// Bytes of the observation line being read.
    partial: Vec<u8>,
    /// The refusals to print, redacted (`R25`).
    refusals: BTreeSet<String>,
}

impl LearnRun {
    /// An empty `--learn` collector.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds the bytes read from `obs_fd`, parsing every complete line.
    ///
    /// A line that is not a [`WireSqlObs`] is ignored rather than failing the
    /// run: dbproxy is the writer, and the worst a malformed line can do is cost
    /// one observation.
    pub fn push_bytes(&mut self, bytes: &[u8]) {
        self.partial.extend_from_slice(bytes);
        while let Some(at) = self.partial.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = self.partial.drain(..=at).collect();
            let text = String::from_utf8_lossy(&line);
            let text = text.trim_end_matches(['\n', '\r']);
            if text.is_empty() {
                continue;
            }
            if let Ok(obs) = serde_json::from_str::<WireSqlObs>(text) {
                if let blastit_sqlpolicy::LearnVerdict::Refused { redacted, reason } = &obs.verdict
                {
                    self.refusals.insert(format!("{redacted}: {reason}"));
                }
                self.observations.push(obs);
            }
        }
        // A writer that never newline-terminates must not grow without bound.
        if self.partial.len() > 1024 * 1024 {
            self.partial.clear();
        }
    }

    /// Records one scheduler event, keeping the requests it could not route.
    ///
    /// `event` is the JSON line the scheduler wrote; only `request` events
    /// without a `route` are interesting — those are the `--learn` fallback
    /// requests, and each proposes a `[[route]]` (`R26`, `R28`).
    pub fn note_event(&mut self, event: &str) {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(event) else {
            return;
        };
        if value.get("event").and_then(serde_json::Value::as_str) != Some("request") {
            return;
        }
        // §8.1: `route` is `null` on a request that matched nothing, so "is
        // there a string?" is the question, not "is the key there?".
        if value
            .get("route")
            .and_then(serde_json::Value::as_str)
            .is_some()
        {
            return;
        }
        // An `unmatched` request never reached a view: the scheduler refused it before
        // the fallback (an upgrade, `request_begin.rs`, is answered `404` that way), so
        // there is nothing the fallback served to propose a route for.
        if value.get("outcome").and_then(serde_json::Value::as_str) == Some("unmatched") {
            return;
        }
        let method = value
            .get("method")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let path = value
            .get("path")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        if !method.is_empty() && !path.is_empty() {
            self.unrouted.insert((method.to_string(), path.to_string()));
        }
    }

    /// Whether anything at all was observed.
    pub fn is_empty(&self) -> bool {
        self.observations.is_empty() && self.unrouted.is_empty()
    }

    /// Writes the proposals next to the manifest and returns the exit code.
    ///
    /// `0` when every observation was grantable and the write succeeded; `1` when
    /// a statement was refused or the manifest could not be written, which is the
    /// documented `dev --learn` failure (`R25`, §1.1).
    pub fn finish(self, manifest: &Path, uid_base: u32, pretty: bool) -> i32 {
        for refusal in &self.refusals {
            eprintln!("learn: refused {refusal}");
        }
        let refused = self.refusals.len();
        if self.is_empty() && refused == 0 {
            // A run that saw nothing has nothing to read or write; it is still a
            // clean, honest `--learn`.
            print_summary(manifest, pretty, 0, 0);
            return 0;
        }

        // The boot read the file, but `--learn` runs for as long as the suite
        // does and the path can have been swapped since: `config::read_manifest`
        // is `blastfile::read`, which refuses a FIFO or a device from its
        // metadata before opening it, so an observation can never block the
        // write path. Its sentence escapes the path, so a newline-bearing
        // `BLASTIT_MANIFEST` still prints one line.
        let source = match crate::config::read_manifest(manifest) {
            Ok(source) => source,
            Err(err) => {
                eprintln!("learn: {}", err.sentence(manifest));
                return 1;
            }
        };
        let parsed = match Manifest::parse_blastfile(&source, uid_base) {
            Ok((manifest, _warnings)) => manifest,
            Err(errors) => {
                eprintln!("learn: {errors}");
                return 1;
            }
        };
        let (edits, note) = self.edits(&parsed);
        if let Some(note) = note {
            eprintln!("learn: {note}");
        }
        let routes_added = edits.views.len();
        let queries_added: usize = edits.grants.iter().map(|grant| grant.queries.len()).sum();
        let edited = match apply_edits(&source, &edits) {
            Ok(edited) => edited,
            Err(err) => {
                eprintln!("learn: {err}");
                return 1;
            }
        };
        if edited != source
            && let Err(err) = write_atomic(manifest, &edited)
        {
            eprintln!("learn: {}: {err}", crate::config::display_path(manifest));
            return 1;
        }

        print_summary(manifest, pretty, routes_added, queries_added);
        if refused > 0 { 1 } else { 0 }
    }

    /// The edits this run proposes, filtered against the grants already there
    /// (`R27`: `--learn` writes only views and exact `queries`).
    fn edits(&self, manifest: &Manifest) -> (BlastfileEdits, Option<String>) {
        let mut edits = BlastfileEdits::default();
        let names: BTreeSet<String> = manifest
            .routes()
            .iter()
            .map(|route| route.name().to_string())
            .collect();

        // Views: one per name, the methods and patterns collected from every
        // unrouted request. A path a literal pattern cannot carry (a brace the
        // grammar reads as a placeholder, a quote, a control byte) is not
        // proposed: the writer would refuse the whole file for it. Neither is a
        // scanner probe or a path a `static` mount already answers: `--learn`
        // never invents a view for an attacker's path or for files the
        // responder serves (`R14`, `R28`).
        let mounts = blastit_manifest::MountTable::new(manifest);
        let mut proposed: BTreeMap<String, (BTreeSet<String>, Vec<String>)> = BTreeMap::new();
        let mut used = names.clone();
        for (method, path) in &self.unrouted {
            if !crate::check::infer_routes::is_learnable_path(path) || mounts.lookup(path).is_some()
            {
                continue;
            }
            let (name, pattern) = name_and_pattern(path);
            if !crate::check::pattern_is_writable(path) {
                continue;
            }
            let mut candidate = name.clone();
            let mut suffix = 2;
            while used.contains(&candidate) {
                candidate = format!("{name}-{suffix}");
                suffix += 1;
            }
            let entry = proposed.entry(candidate).or_default();
            entry.0.insert(method.to_ascii_uppercase());
            if !entry.1.contains(&pattern) {
                entry.1.push(pattern);
            }
        }
        for (name, (methods, patterns)) in proposed {
            used.insert(name.clone());
            edits.views.push(ProposedView {
                name,
                methods: methods.into_iter().collect(),
                patterns,
            });
        }

        // Statements that ran on the reserved fallback view belong to an
        // unrouted request, and a per-route socket cannot say which one. When
        // this run proposes exactly one view, every unrouted request maps to it,
        // so the attribution is exact; with more than one the statement cannot be
        // placed, and guessing would hand one new view another's grants. This is
        // what makes one `dev --learn` pass write the queries of the view it
        // discovered (R26, R27, `docs/local.md`).
        //
        // The same reasoning forbids attributing them when *any* unrouted request
        // was one `--learn` refuses to turn into a view: a probe's `/.env` or
        // `/../etc/passwd` request has no path on its statement, so its SQL would
        // land in the one legitimate view's `queries`.
        let unattributable = self.unrouted.iter().any(|(_, path)| {
            !crate::check::infer_routes::is_learnable_path(path) || mounts.lookup(path).is_some()
        });
        let fallback_owner = match edits.views.as_slice() {
            [only] if !unattributable => Some(only.name.clone()),
            _ => None,
        };
        let note = unattributable.then(|| {
            "an unrouted request was a path --learn never turns into a view (a traversal, a \
             dotfile, or a `static` mount), so this run's split-socket statements are not \
             attributed to any view; grant what your application really ran by hand"
                .to_string()
        });

        // Grants: only grantable statements, only routes the manifest declares
        // or this run proposes. An existing route's own grants are filtered out;
        // a proposed route has none yet.
        let mut seen: BTreeSet<(String, String, String)> = BTreeSet::new();
        let mut grants: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
        for obs in &self.observations {
            let ObsTarget::Routed { route } = &obs.target else {
                continue;
            };
            let route = if route == LEARN_FALLBACK_ROUTE {
                let Some(owner) = &fallback_owner else {
                    continue;
                };
                owner.clone()
            } else {
                route.clone()
            };
            let Some(normalized) = obs.verdict.normalized() else {
                continue;
            };
            let proxy = ProxyName::new(obs.proxy.clone());
            if let Some(index) = manifest
                .routes()
                .iter()
                .position(|candidate| candidate.name() == route)
            {
                let already_granted = manifest
                    .effective_grants(index)
                    .get(&proxy)
                    .and_then(Grant::as_postgresql)
                    .is_some_and(|grant| grant.queries().iter().any(|query| query == normalized));
                if already_granted
                    || manifest.is_query_covered_by_tables_or_groups(index, &proxy, normalized)
                {
                    continue;
                }
            }
            if !seen.insert((route.clone(), obs.proxy.clone(), normalized.to_string())) {
                continue;
            }
            grants
                .entry((route.clone(), obs.proxy.clone()))
                .or_default()
                .push(normalized.to_string());
        }
        for ((view, proxy), queries) in grants {
            edits.grants.push(ProposedGrant {
                view,
                // The unnamed `postgres { … }` block is the store `db` (§7.4);
                // a named store is written `postgres <name> { … }`.
                store: (proxy != blastit_manifest::blastfile::DEFAULT_STORE).then_some(proxy),
                queries,
                tables: std::collections::BTreeMap::new(),
                functions: std::collections::BTreeSet::new(),
            });
        }
        (edits, note)
    }
}

/// Adopts the write end of an observation pipe (`R29`).
///
/// # Safety
///
/// `fd` is a descriptor stage 0 cleared `FD_CLOEXEC` on and handed to stage 1;
/// the caller transfers ownership exactly once.
///
/// # Errors
///
/// [`std::io::Error`] when the descriptor cannot be switched to non-blocking.
pub unsafe fn adopt_fd(fd: RawFd) -> io::Result<OwnedFd> {
    // SAFETY: the caller's contract above is this function's.
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    rustix::fs::fcntl_setfl(&owned, rustix::fs::OFlags::NONBLOCK)?;
    Ok(owned)
}

/// Reads whatever an adopted observation descriptor holds, without blocking.
///
/// Returns `false` once the writer is gone, so the supervisor can stop polling
/// a descriptor that will never say anything again.
pub fn drain_until_closed(fd: &OwnedFd, run: &mut LearnRun) -> bool {
    let borrowed = fd.as_fd();
    let mut buffer = [0u8; 16 * 1024];
    loop {
        match rustix::io::read(borrowed, &mut buffer) {
            Ok(0) => return false,
            Ok(read) => run.push_bytes(&buffer[..read]),
            Err(rustix::io::Errno::INTR) => {}
            Err(rustix::io::Errno::WOULDBLOCK) => return true,
            Err(_) => return false,
        }
    }
}
