//! The paths a deployment boot hands its workers, and the checks that
//! authorise each of them before a listener binds (`ADR-0010` §3, design `R7`,
//! `B2-R5`).

use std::io;
use std::path::{Path, PathBuf};

use super::elf::{dynamic_search_paths, resolve_search_entry};
use super::facts::{Facts, facts_of, has_file_caps, protected};

// ---------------------------------------------------------------------------
// Production provenance (`ADR-0010` §3, design `R7` / `B2-R5`)
// ---------------------------------------------------------------------------
//
// A deployment boot hands its workers two kinds of path: files a worker
// `dlopen`s (`libphp`, the per-minor shim, an interpreter) and trees it reads
// (`manifest_dir` — every PHP worker's `cwd` and `include_path` — plus a route's
// `entry` and `static.root`). Every one of them is chosen by the route uids'
// code at some point, so the boot authorises them once, in stage 0, before a
// listener binds. `blastit dev` and `blastit check` deliberately do not: the
// shim a developer just built lives in `target/php-sapi`, inside a checkout that
// uid owns and writes, so the same rule would refuse every development boot
// while protecting nothing (the uid that could replace the shim is the uid that
// already runs the boot). A deployment has no such coincidence.

/// One path a deployment boot authorises before a worker is given it
/// (`ADR-0010` §3, design `R7`/`B2-R5`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Claim {
    /// How a refusal names it: `the NTS libphp`, `route "app": [route.php]
    /// entry "public/index.php"`, ….
    pub what: String,
    /// The path, resolved as the boot will open it.
    pub path: PathBuf,
    /// Whether a group write is admitted when the group is root's (gid 0). Set
    /// only for the `node` binary (`ADR-0018` §4); every other write is refused.
    pub root_group_may_write: bool,
}

impl Claim {
    /// A claim on `path`, named `what` in every refusal.
    #[must_use]
    pub fn new(what: impl Into<String>, path: impl Into<PathBuf>) -> Self {
        Self {
            what: what.into(),
            path: path.into(),
            root_group_may_write: false,
        }
    }

    /// Admits a group write when the group is root's, so a file only root can write
    /// passes whatever its group is for root. Other writers are still refused.
    #[must_use]
    pub fn root_group_may_write(mut self) -> Self {
        self.root_group_may_write = true;
        self
    }
}

/// The paths a deployment boot hands its workers, and the uid that must own them
/// (design `R7`/`B2-R5`).
///
/// Two lists, because the two questions differ:
///
/// * [`objects`](Self::objects) are files a worker `dlopen`s or `execve`s
///   (`libphp`, a shim, an interpreter). Besides "no other uid can replace it"
///   they may carry no file capabilities a child's emptied bounding set cannot
///   honour, and no `DT_RPATH`/`DT_RUNPATH` entry into a directory a route uid
///   can write — the loader resolves their `DT_NEEDED` from there;
/// * [`trees`](Self::trees) are read, never loaded (`manifest_dir`, a route's
///   `entry`, a `static.root`): a PHP worker's `cwd` and `include_path` are that
///   tree, so a route uid that can write a file into it chooses what the worker
///   will `include`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Provenance {
    /// The uid that owns the installation: root, or init's own uid in a
    /// rootless deployment. Only root and this uid may own the paths.
    pub init_uid: u32,
    /// The files a worker loads.
    pub objects: Vec<Claim>,
    /// The trees a worker reads.
    pub trees: Vec<Claim>,
}

impl Provenance {
    /// Authorises [`Self::objects`]: ownership and permissions, no file
    /// capabilities, and zero writable `DT_RPATH`/`DT_RUNPATH` entries.
    ///
    /// # Errors
    ///
    /// The first refusal, naming the claim, its path, what is wrong with it and
    /// the command that fixes it.
    pub fn check_objects(&self) -> Result<(), String> {
        self.check_objects_with(has_file_caps)
    }

    /// [`check_objects`](Self::check_objects) with the capability predicate
    /// **injected**, the way [`placement`](super::placement) takes `caps_of`.
    ///
    /// `setxattr` on `security.capability` needs `CAP_SETFCAP`, so no
    /// unprivileged test can put the attribute on a file it made — and a test
    /// that early-returns when it is not root leaves the `!has_file_caps`
    /// refusal with no witness in `make check`. Private on purpose:
    /// the only caller besides [`check_objects`](Self::check_objects) is this
    /// module's tests, and the boot always reads the real attribute.
    fn check_objects_with(
        &self,
        caps_of: impl Fn(&Path) -> io::Result<bool>,
    ) -> Result<(), String> {
        for claim in &self.objects {
            self.cannot_be_replaced(claim)?;
            match caps_of(&claim.path) {
                Ok(false) => {}
                Ok(true) => {
                    return Err(format!(
                        "{} ({}) carries file capabilities (security.capability), and a child \
                         whose bounding set is empty cannot honour them: strip them with \
                         `setcap -r {}`, and give the capability to the file init runs instead \
                         (D6/B1)",
                        claim.what,
                        claim.path.display(),
                        claim.path.display()
                    ));
                }
                Err(err) => {
                    return Err(format!(
                        "{} ({}): its file capabilities cannot be read ({err}), so the boot \
                         cannot tell whether a child would inherit a privilege it must not have",
                        claim.what,
                        claim.path.display()
                    ));
                }
            }
            self.no_writable_search_path(claim)?;
        }
        Ok(())
    }

    /// Authorises [`Self::trees`]: ownership and permissions only, because the
    /// tree is read rather than loaded.
    ///
    /// # Errors
    ///
    /// The first refusal, naming the claim, its path, what is wrong with it and
    /// the command that fixes it.
    pub fn check_trees(&self) -> Result<(), String> {
        for claim in &self.trees {
            self.cannot_be_replaced(claim)?;
        }
        Ok(())
    }

    /// `B2`: one path another uid could replace, and the fix.
    ///
    /// A symbolic link on the path is judged like the file it names: its owner
    /// by the same rule, and every directory it is reached through (#404).
    fn cannot_be_replaced(&self, claim: &Claim) -> Result<(), String> {
        let mut facts = facts_of(&claim.path).map_err(|err| {
            format!(
                "{} ({}): it cannot be inspected ({err}), so the boot cannot tell whether \
                 another uid could replace it",
                claim.what,
                claim.path.display()
            )
        })?;
        if claim.root_group_may_write {
            facts.writable_by_others = facts.writable_beyond_root_group;
        }
        protected(&facts, self.init_uid).map_err(|wrong| {
            format!(
                "{} ({}) could be replaced by another uid: {wrong}. chown it to root (or to \
                 init's uid, {}), remove the group and other write bits (chmod 0644 for a file, \
                 0755 for a directory), do the same to every directory above it and to every \
                 symbolic link on its path (`chown -h` for a link, which has no mode)",
                claim.what,
                claim.path.display(),
                self.init_uid
            )
        })
    }

    /// `R7`: zero `DT_RPATH`/`DT_RUNPATH` entries into a directory another uid
    /// can write, decided from the file's dynamic section without loading it.
    fn no_writable_search_path(&self, claim: &Claim) -> Result<(), String> {
        let origin = std::fs::canonicalize(&claim.path)
            .ok()
            .and_then(|path| path.parent().map(Path::to_path_buf));
        for entry in dynamic_search_paths(&claim.path)? {
            let Some(directory) = resolve_search_entry(&entry, origin.as_deref()) else {
                return Err(format!(
                    "{} ({}) has a DT_RPATH/DT_RUNPATH entry {entry:?} this boot cannot resolve \
                     statically — a relative path, an empty element (the loader reads that as \
                     the worker's own working directory), or a token other than `$ORIGIN` — so \
                     the boot cannot tell where the loader would look: relink it with no \
                     `-rpath` (a distro package does), or with an absolute directory only root \
                     or init's uid can write",
                    claim.what,
                    claim.path.display()
                ));
            };
            let facts = self.facts_of_nearest(&directory).map_err(|err| {
                format!(
                    "{} ({}) has a DT_RPATH/DT_RUNPATH entry {entry:?} naming {}: {err}",
                    claim.what,
                    claim.path.display(),
                    directory.display()
                )
            })?;
            if let Err(wrong) = protected(&facts, self.init_uid) {
                return Err(format!(
                    "{} ({}) has a DT_RPATH/DT_RUNPATH entry {entry:?} naming {}, which another \
                     uid could write: {wrong}. The loader resolves the object's DT_NEEDED from \
                     there, so that uid chooses code this worker loads: relink it with no \
                     `-rpath` (a distro package does), or with a directory only root or init's \
                     uid can write",
                    claim.what,
                    claim.path.display(),
                    directory.display()
                ));
            }
        }
        Ok(())
    }

    /// [`facts_of`] for a directory that need not be there.
    ///
    /// A search path naming a directory that does not exist is not a place
    /// anything can be loaded from *today* — what decides is the nearest
    /// existing directory above it, because a writable one means a route uid
    /// could create the rest and drop a `DT_NEEDED` object in it.
    fn facts_of_nearest(&self, directory: &Path) -> Result<Facts, String> {
        let mut candidate = directory;
        loop {
            match facts_of(candidate) {
                Ok(facts) => return Ok(facts),
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    candidate = candidate.parent().ok_or_else(|| {
                        format!("{} cannot be inspected ({err})", directory.display())
                    })?;
                }
                Err(err) => {
                    return Err(format!(
                        "{} cannot be inspected ({err})",
                        directory.display()
                    ));
                }
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{MetadataExt, symlink};
    use std::path::Path;

    use blastit_testkit::scratch::Scratch;

    use super::Provenance;

    /// A scratch directory under the workspace's `target/`: removed when the case
    /// passes, kept for evidence when it fails (ADR-0019).
    fn new_scratch(tag: &str) -> Scratch {
        Scratch::shared(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp"),
            "provenance-nearest",
            tag,
        )
    }

    /// The nearest-existing judgement needs no fixture of its own: the decision
    /// reads only the directory it is given.
    fn provenance() -> Provenance {
        Provenance {
            init_uid: 0,
            objects: Vec::new(),
            trees: Vec::new(),
        }
    }

    #[test]
    fn a_missing_directory_through_a_link_is_judged_at_the_real_directory_and_the_link() {
        let scratch = new_scratch("through-link");
        let real = scratch.path().join("real");
        blastit_testkit::fs::create_dirs(&real).expect("the real directory");
        let link = scratch.path().join("link");
        symlink(&real, &link).expect("the link");
        let facts = provenance()
            .facts_of_nearest(&link.join("lib"))
            .expect("the nearest existing directory is judged, not refused");
        assert_eq!(facts.owner, fs::metadata(&real).expect("real").uid());
        assert_eq!(facts.links.len(), 1, "{facts:?}");
        // The walk resolves `..` in the manifest path, so compare canonically.
        let canonical = fs::canonicalize(scratch.path()).expect("the scratch directory");
        assert_eq!(facts.links[0].path, canonical.join("link"));
    }

    #[test]
    fn a_dangling_link_on_the_way_is_an_error_not_an_admission() {
        let scratch = new_scratch("dangling");
        let link = scratch.path().join("dangling");
        symlink(scratch.path().join("nowhere"), &link).expect("the link");
        let err = provenance()
            .facts_of_nearest(&link.join("lib"))
            .expect_err("a link that names nothing cannot be judged");
        assert!(err.contains("cannot be inspected"), "{err}");
    }

    #[test]
    fn a_missing_plain_directory_is_judged_at_its_nearest_existing_ancestor() {
        let scratch = new_scratch("plain");
        let facts = provenance()
            .facts_of_nearest(&scratch.path().join("a/b"))
            .expect("the nearest existing ancestor is judged");
        assert!(facts.links.is_empty(), "{facts:?}");
        assert_eq!(
            facts.owner,
            fs::metadata(scratch.path()).expect("scratch").uid()
        );
    }
}
