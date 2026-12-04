//! The manifest itself: its fields, its accessors and the effective grants it hands out.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use blastit_sqlpolicy::{Allowlist, TableGrants, restore_parameters};

use super::*;
use crate::error::{Location, ManifestError, ManifestErrors, ManifestWarning};
use crate::validate;

/// A parsed manifest: the routing table and every capability it hands out
/// (§5.1, §6).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    version: u32,
    app: Option<String>,
    name: Option<String>,
    preload: Vec<String>,
    global_groups: Vec<String>,
    proxies: BTreeMap<ProxyName, Proxy>,
    groups: BTreeMap<String, Group>,
    routes: Vec<Route>,
    mounts: Vec<StaticMount>,
    php: Option<PhpPolicy>,
    route_lines: Vec<u32>,
    unresolved_grants: Vec<UnresolvedGrant>,
}

impl Manifest {
    /// Checks everything that needs the whole document, on the given uid base
    /// (§6), and returns the non-fatal warnings.
    pub fn validate(&self, base: u32) -> Result<Vec<ManifestWarning>, ManifestErrors> {
        validate::validate(self, base)
    }

    /// [`Manifest::validate`] on [`crate::UidLayout::DEFAULT_BASE`].
    pub fn validate_default(&self) -> Result<Vec<ManifestWarning>, ManifestErrors> {
        self.validate(crate::UidLayout::DEFAULT_BASE)
    }

    /// The manifest version; always `1` for a manifest that parsed.
    pub fn version(&self) -> u32 {
        self.version
    }

    /// Whether two manifests describe the same document, ignoring where each
    /// route was written (§4.4).
    ///
    /// [`Manifest::route_lines`] is the only field left out: it holds source
    /// positions, and a formatter or an editor may move a route to another line
    /// without changing what the manifest means (`R7`, `P4`). Every other
    /// field, `unresolved_grants` included, has to match.
    pub fn equivalent(&self, other: &Self) -> bool {
        self.version == other.version
            && self.app == other.app
            && self.name == other.name
            && self.preload == other.preload
            && self.global_groups == other.global_groups
            && self.proxies == other.proxies
            && self.groups == other.groups
            && self.routes == other.routes
            && self.mounts == other.mounts
            && self.php == other.php
            && self.unresolved_grants == other.unresolved_grants
    }

    /// The application's name, from the Blastfile's `app "<name>"` (§4.3).
    ///
    /// Carried, not interpreted: nothing in 0.2.0 reads it. The retired TOML
    /// format has no spelling for it, so a manifest read by that reader always
    /// answers `None`.
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// The top-level `app`: the WSGI callable, `module:attribute`, exactly as
    /// written (`R7`).
    ///
    /// The manifest only carries it; `BLASTIT_APP` overrides it and the
    /// supervisor is what turns it into a Python object. `None` means the file
    /// names no callable, and then `BLASTIT_APP` has to.
    pub fn app(&self) -> Option<&str> {
        self.app.as_deref()
    }

    /// The top-level `preload` modules, in the order written, deduplicated
    /// (`R7`).
    ///
    /// `preload = "mod"` and `preload = ["mod"]` are the same list. An empty
    /// list means the manifest preloads nothing; `BLASTIT_PRELOAD` overrides
    /// it.
    pub fn preload(&self) -> &[String] {
        &self.preload
    }

    /// The top-level `groups` list: groups attached to every route (§6).
    pub fn global_groups(&self) -> &[String] {
        &self.global_groups
    }

    /// Every `[proxy.<name>]` declaration, by name.
    pub fn proxies(&self) -> &BTreeMap<ProxyName, Proxy> {
        &self.proxies
    }

    /// One proxy declaration, by name.
    pub fn proxy(&self, name: &str) -> Option<&Proxy> {
        self.proxies.get(name)
    }

    /// Every `[group.<name>]` section, by name.
    pub fn groups(&self) -> &BTreeMap<String, Group> {
        &self.groups
    }

    /// One group, by name.
    pub fn group(&self, name: &str) -> Option<&Group> {
        self.groups.get(name)
    }

    /// The routes the `view` entries lowered to, in manifest order — which is
    /// matching order (§6).
    pub fn routes(&self) -> &[Route] {
        &self.routes
    }

    /// How many routes the manifest declares.
    pub fn route_count(&self) -> usize {
        self.routes.len()
    }

    /// One route by index.
    pub fn route(&self, index: usize) -> Option<&Route> {
        self.routes.get(index)
    }

    /// The top-level static mounts, in file order (§9.1).
    ///
    /// Mounts are tried before views, longest prefix first, so a static mount
    /// never shadows a view (§9.2). A mount owns no uid and starts no process.
    pub fn mounts(&self) -> &[StaticMount] {
        &self.mounts
    }

    /// The one `entrypoint php` front controller for the whole file (§12.2).
    ///
    /// `Some` makes the manifest its own executor: it needs no `app`, and every
    /// request no mount answers reaches `entry` inside an embedded `libphp`
    /// worker. The retired TOML reader fills this from the first route that
    /// declares `[route.php]`, and keeps each route's own block as well.
    pub fn php(&self) -> Option<&PhpPolicy> {
        self.php.as_ref()
    }

    /// True when the manifest declares no `app` and answers every request from
    /// the filesystem: no callable, no front controller, at least one mount
    /// (§9.5).
    ///
    /// A `Blastfile`'s mounts are the file's, so a static-only file is mounts and
    /// **no views**, and the `routes.is_empty()` arm below is the whole answer
    /// for it. The `route.static_policy()` arm is the retired per-route block's
    /// compatibility path — no `Blastfile` can reach it, and it goes with the
    /// per-route pair. It is **not** a second definition:
    /// a `Blastfile` never reaches it. `BLASTIT_APP` may still supply an app, so
    /// this is the manifest-level answer and the boot decides what to do with it.
    pub fn is_all_static(&self) -> bool {
        if self.app.is_some() || self.php.is_some() {
            return false;
        }
        if self.routes.is_empty() {
            return !self.mounts.is_empty();
        }
        self.routes
            .iter()
            .all(|route| route.static_policy().is_some())
    }

    /// True when the manifest needs no `BLASTIT_APP`: the file's one front
    /// controller answers every view (`entrypoint php`, §12.2), or the file is
    /// static mounts and no views (§9.5).
    ///
    /// This is the **one** answer to "does this file need a callable"; the boot's
    /// `runs_own_executors` and `is_static_only` are this predicate under the
    /// names the boot reads it by. An `entrypoint php` no view reaches is still
    /// `true` here: §12.2 makes that the `EntrypointNotReached` warning, never a
    /// missing app, so a static mount and a front controller can ship together
    /// before the catch-all view exists.
    ///
    /// The per-route arms are the retired per-route blocks' compatibility path
    /// (they are unreachable from a `Blastfile` and go with that pair). A
    /// `Blastfile` never sets `route.php()` or
    /// `route.static_policy()`, so for it this reduces to §9.5's two shapes. An
    /// empty manifest is not bootable without an app.
    pub fn can_boot_without_app(&self) -> bool {
        let any_route_declares = self
            .routes
            .iter()
            .any(|route| route.php().is_some() || route.static_policy().is_some());
        if self.php.is_some() && !any_route_declares {
            // §12.2: one entrypoint, every view.
            return true;
        }
        if self.routes.is_empty() {
            return self.php.is_some() || !self.mounts.is_empty();
        }
        self.routes
            .iter()
            .all(|route| route.static_policy().is_some() || route.php().is_some())
    }

    /// The one-based line of every `view` header, in routing order.
    ///
    /// A boot error names the Blastfile line it came from, and the model no
    /// longer remembers where a `view` was written, so the reader keeps the
    /// header lines beside the routes.
    pub fn route_lines(&self) -> Vec<u32> {
        self.route_lines.clone()
    }

    /// The declared roots, mount index and absolute path, in mount order: the
    /// input of [`Manifest::check_static_roots`] and of the responder-uid
    /// visibility probe (`R13`, §9.6).
    ///
    /// A root belongs to a top-level `static "<prefix>"` mount, not to a view: a
    /// static-only file has mounts and no routes, and its roots still have to be
    /// audited (§9.5).
    pub fn static_roots(&self, manifest_dir: &Path) -> Vec<(usize, PathBuf)> {
        self.mounts
            .iter()
            .enumerate()
            .map(|(index, mount)| (index, manifest_dir.join(&mount.policy.root)))
            .collect()
    }

    /// Checks that every declared static root exists, is a directory and can be
    /// listed, relative to `manifest_dir` (`R2`, `R13`, §9.6).
    ///
    /// Deliberately separate from [`Manifest::validate`]: a manifest has to
    /// validate before its build output exists (the documentation fences are
    /// parsed from the repository root, where no `public/` does), while a boot
    /// or `check` must refuse a root it could never serve. Symlinks are
    /// followed, so a `current/public` deployment works.
    pub fn check_static_roots(&self, manifest_dir: &Path) -> Result<(), ManifestErrors> {
        let mut errors = Vec::new();
        for (index, mount) in self.mounts.iter().enumerate() {
            let policy = &mount.policy;
            let root = manifest_dir.join(&policy.root);
            let reason = match std::fs::metadata(&root) {
                Err(error) => Some(root_reason(&error)),
                Ok(metadata) if !metadata.is_dir() => Some(NOT_A_DIRECTORY),
                Ok(_) => match std::fs::read_dir(&root) {
                    Err(error) => Some(root_reason(&error)),
                    // A directory that answers its first entry with an error is
                    // not listable, and a root the responder cannot list is one
                    // it cannot serve.
                    Ok(mut entries) => match entries.next() {
                        Some(Err(error)) => Some(root_reason(&error)),
                        Some(Ok(_)) | None => None,
                    },
                },
            };
            if let Some(reason) = reason {
                errors.push(ManifestError::StaticRootUnusable {
                    location: Location::Mount {
                        index,
                        prefix: mount.prefix.clone(),
                    },
                    root: policy.root.clone(),
                    reason,
                });
            }
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(ManifestErrors::new(errors))
        }
    }

    /// The union of the grants a route ends up with, per proxy (§6).
    ///
    /// The union is taken in a stable order — the global groups in order, then
    /// the route's groups, then the route's inline grants — and is deduplicated
    /// by statement. `transaction_control` is on when any contributor turns it
    /// on. A proxy whose union allows nothing is absent, because a route with
    /// no grant gets no listener for it at all (§2.2).
    ///
    /// Grants are returned as written, resolved through their proxy's protocol;
    /// a caller that only knows `postgresql` narrows them with
    /// [`Grant::as_postgresql`].
    ///
    /// An out-of-range index has no grants.
    pub fn effective_grants(&self, route_index: usize) -> BTreeMap<ProxyName, Grant> {
        let Some(route) = self.routes.get(route_index) else {
            return BTreeMap::new();
        };

        let mut merged: BTreeMap<ProxyName, Grant> = BTreeMap::new();
        for group in self
            .global_groups
            .iter()
            .chain(route.groups.iter())
            .filter_map(|name| self.groups.get(name))
        {
            merge_grants(&mut merged, &group.grants);
        }
        merge_grants(&mut merged, &route.grants);

        merged
            .into_iter()
            .filter(|(_, grant)| !grant.is_empty())
            .collect()
    }

    /// Grants written for a proxy the manifest never declares, in the order
    /// they were found.
    pub(crate) fn unresolved_grants(&self) -> &[UnresolvedGrant] {
        &self.unresolved_grants
    }

    /// The same manifest with its top-level `app`; parsing is the only caller.
    ///
    /// `#[doc(hidden)]`: the crate's integration tests build the expected model
    /// of the §20 R8 parity oracle with it.
    #[doc(hidden)]
    pub fn with_app(mut self, app: Option<String>) -> Self {
        self.app = app;
        self
    }

    /// The same manifest with its application name; parsing is the only caller
    /// (§4.3).
    ///
    /// `#[doc(hidden)]`: the crate's integration tests build the expected model
    /// of the §20 R8 parity oracle with it.
    #[doc(hidden)]
    pub fn with_name(mut self, name: Option<String>) -> Self {
        self.name = name;
        self
    }

    /// The same manifest with its static mounts; parsing is the only caller
    /// (§9.1).
    ///
    /// `#[doc(hidden)]`: the crate's integration tests build the expected model
    /// of the §20 R8 parity oracle with it.
    #[doc(hidden)]
    pub fn with_mounts(mut self, mounts: Vec<StaticMount>) -> Self {
        self.mounts = mounts;
        self
    }

    /// The same manifest with its one front controller; parsing is the only
    /// caller (§12.2).
    ///
    /// `#[doc(hidden)]`: the crate's integration tests build the expected model
    /// of the §20 R8 parity oracle with it.
    #[doc(hidden)]
    pub fn with_php(mut self, php: Option<PhpPolicy>) -> Self {
        self.php = php;
        self
    }

    /// The same manifest with its top-level `preload`; parsing is the only
    /// caller.
    ///
    /// `#[doc(hidden)]`: the crate's integration tests build the expected model
    /// of the §20 R8 parity oracle with it.
    #[doc(hidden)]
    pub fn with_preload(mut self, preload: Vec<String>) -> Self {
        self.preload = preload;
        self
    }

    /// The same manifest with the lines its `view` headers were written on;
    /// the reader is the only caller.
    pub(crate) fn with_route_lines(mut self, route_lines: Vec<u32>) -> Self {
        self.route_lines = route_lines;
        self
    }

    /// Whether a statement is already allowed by the route's own table grants
    /// or by the grants of a group it takes (`R34`).
    ///
    /// `blastit check` uses this to tell a `queries` entry that is really
    /// unused from one the route may run anyway through
    /// `[route.<db>.tables]` or an attached group: only the former is a
    /// `dead_grant`.
    ///
    /// The route's own `queries` are deliberately not consulted — that entry is
    /// the one being judged, so it cannot be its own coverage — but its table
    /// grants are, and so are the queries, tables and `unrestricted` flag of
    /// the global groups and the route's groups. The statement is matched
    /// exactly after normalisation, or by analysis against those table grants.
    pub fn is_query_covered_by_tables_or_groups(
        &self,
        route_index: usize,
        proxy: &ProxyName,
        normalized_sql: &str,
    ) -> bool {
        let Some(route) = self.routes.get(route_index) else {
            return false;
        };

        let mut tables = TableGrants::default();
        let mut queries: Vec<String> = Vec::new();
        let mut transaction_control = false;
        let mut unrestricted = false;

        // The route's own table grants cover a statement; its `queries` do not.
        if let Some(grant) = route.grant(proxy).and_then(Grant::as_postgresql) {
            tables.merge_from(grant.tables());
            transaction_control |= grant.transaction_control();
            unrestricted |= grant.is_unrestricted();
        }

        // Every group the route takes, globally or by name.
        for grant in self
            .global_groups
            .iter()
            .chain(route.groups().iter())
            .filter_map(|name| self.groups.get(name))
            .filter_map(|group| group.grant(proxy))
            .filter_map(Grant::as_postgresql)
        {
            for query in grant.queries() {
                if !queries.contains(query) {
                    queries.push(query.clone());
                }
            }
            tables.merge_from(grant.tables());
            transaction_control |= grant.transaction_control();
            unrestricted |= grant.is_unrestricted();
        }

        if unrestricted {
            return true;
        }
        Allowlist::new(queries, transaction_control)
            .with_tables(tables)
            .check(&restore_parameters(normalized_sql))
            .is_allowed()
    }

    /// Builds a manifest from its parts; parsing is the only intended caller.
    pub(crate) fn assemble(
        version: u32,
        global_groups: Vec<String>,
        proxies: BTreeMap<ProxyName, Proxy>,
        groups: BTreeMap<String, Group>,
        routes: Vec<Route>,
        unresolved_grants: Vec<UnresolvedGrant>,
    ) -> Self {
        Self {
            version,
            app: None,
            name: None,
            preload: Vec::new(),
            global_groups,
            proxies,
            groups,
            routes,
            mounts: Vec::new(),
            php: None,
            route_lines: Vec::new(),
            unresolved_grants,
        }
    }

    /// Builds a manifest from the parts the §20 R8 parity oracle compares.
    ///
    /// `#[doc(hidden)]`: `lower` is the only production builder (§4.3), and an
    /// integration test is a separate crate that cannot reach `assemble`. The
    /// oracle builds the **expected** model field by field with this, then
    /// compares it with [`Manifest::equivalent`], so both sides of every row are
    /// readable in one file and neither comes from a document.
    ///
    /// It takes no unresolved grants: a grant on an undeclared store is a
    /// refusal, so no fixture that lowers cleanly has one.
    #[doc(hidden)]
    pub fn from_parts(
        version: u32,
        global_groups: Vec<String>,
        proxies: BTreeMap<ProxyName, Proxy>,
        groups: BTreeMap<String, Group>,
        routes: Vec<Route>,
    ) -> Self {
        Self::assemble(version, global_groups, proxies, groups, routes, Vec::new())
    }
}
