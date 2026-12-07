//! `entrypoint node` at stage 0 (`ADR-0018` §4, §6): the Node binary, its
//! version, and the prebuilt entry.
//!
//! Stage 0 starts no Node process here except `node --version`, which runs with
//! an empty environment, so the answer is the binary's own and not whatever the
//! operator's environment would load. Nothing is built: a missing or stale entry
//! is refused with the build to run (see [`build`]). A deployment also refuses a
//! binary or entry another uid could replace, before it probes anything.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use blastit_manifest::Manifest;
use blastit_sys::node_binary::binary_refusal;
use blastit_view_node::group_or_other_writable;

use super::provenance::{object_is_protected, tree_is_protected};
use super::{NodeGate, NodeScope};
use crate::config::{Config, NodeHandoff};
use crate::host::{Claim, Provenance};
use crate::stage0::current_uid;

mod build;

/// The oldest Node a boot accepts: 22, 24 and 26 are the supported lines
/// (`ADR-0018` §4).
const MIN_MAJOR: u32 = 22;

/// The fixed directories a production boot looks in for `node` (`ADR-0018` §4).
const FIXED_DIRS: [&str; 2] = ["/usr/local/bin", "/usr/bin"];

/// The gate for `entrypoint node`: a [`NodeGate`] with no handoff when the file
/// declares no Node view, the binary and the shim it resolved, or the one sentence
/// that says what to fix.
///
/// The order is the order an operator can act on: the binary (`BLASTIT_NODE`, or
/// the candidate the scope searches), the deployment's provenance of it, of the
/// shim and of the entry, its major version, the shim, and then the entry's
/// freshness. `blastit dev` skips the freshness check: it serves the built entry
/// as it is, and Vite is `#283`.
pub(crate) fn node_refusal(
    config: &Config,
    manifest: &Manifest,
    scope: NodeScope,
) -> Result<NodeGate, String> {
    // `#520`: a `blastit dev` Vite view with no entry has no entry file to check, but its
    // views still need the Node binary and the shim, so the gate resolves both.
    let entry = match manifest.node() {
        Some(node) => Some(node.entry.as_str()),
        None if config.node_entryless => None,
        None => return Ok(NodeGate::default()),
    };
    let found = resolve(config.node.as_deref(), scope)?;
    let shim = locate_shim(scope)?;
    if scope == NodeScope::Deployment {
        provenance(config, &found, entry)?;
        object_is_protected(current_uid(), "the node shim", &shim)?;
    }
    let version = require_version(&found)?;
    if let Some(entry) = entry
        && scope != NodeScope::Development
    {
        build::check(&config.manifest_dir, entry)?;
    }
    let advisory = advisory(
        scope,
        entry
            .map(|entry| config.manifest_dir.join(entry))
            .as_deref(),
        &shim,
    );
    Ok(NodeGate {
        handoff: Some(NodeHandoff {
            binary: found.binary,
            shim,
            link: found.named,
            version,
        }),
        advisory,
    })
}

/// The advisory `dev` and `check` print for each pinned shim or entry production
/// would refuse on its mode alone (`R7`): one `node:` line, in the style of the
/// other dev warnings, naming every such file, its mode and the `chmod go-w` that
/// fixes it. `None` in a deployment, which refuses them, and when no such file is
/// group- or other-writable.
///
/// The `node` binary is not listed: its rule is root's alone (`ADR-0018` §4), and
/// production enforces it while `dev` and `check` admit it silently.
fn advisory(scope: NodeScope, entry: Option<&Path>, shim: &Path) -> Option<String> {
    if scope == NodeScope::Deployment {
        return None;
    }
    let mut pinned = vec![("shim", shim)];
    if let Some(entry) = entry.filter(|entry| entry.is_file()) {
        pinned.push(("entry", entry));
    }
    let writable: Vec<(&str, &Path, u32)> = pinned
        .into_iter()
        .filter_map(|(what, path)| {
            let mode = std::fs::metadata(path).ok()?.permissions().mode() & 0o7777;
            group_or_other_writable(mode).then_some((what, path, mode))
        })
        .collect();
    if writable.is_empty() {
        return None;
    }
    let items: Vec<String> = writable
        .iter()
        .map(|(what, path, mode)| format!("the {what} {} (mode {mode:o})", path.display()))
        .collect();
    let (verb, pronoun) = if writable.len() == 1 {
        ("is", "it")
    } else {
        ("are", "them")
    };
    // Each item already names its path, so the fix is stated once, without repeating them.
    Some(format!(
        "node: {} {verb} group- or other-writable; production refuses {pronoun}. Fix: chmod go-w \
         on the file(s) named above",
        items.join(", "),
    ))
}

/// The file name of the addon for this build's target: `ADR-0018` §4 ships one
/// `libblastit_node-<arch>-<libc>.node` per `{x86_64, aarch64} × {gnu, musl}`.
fn shim_file_name() -> String {
    let libc = if cfg!(target_env = "musl") {
        "musl"
    } else {
        "gnu"
    };
    format!("libblastit_node-{}-{libc}.node", std::env::consts::ARCH)
}

/// The addon a Node view `require()`s: beside the running executable, which is how
/// a release archive, `make install` and the `blastit-node` package ship it, and in
/// `target/node-shim` for `dev` and `check` (where `make install` and `make node-shim`
/// write it, whatever the working directory was).
fn locate_shim(scope: NodeScope) -> Result<PathBuf, String> {
    let name = shim_file_name();
    let mut dirs = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            dirs.push(dir.to_path_buf());
        }
        if scope != NodeScope::Deployment
            && let Some(target) = exe
                .ancestors()
                .find(|dir| dir.file_name() == Some(std::ffi::OsStr::new("target")))
        {
            dirs.push(target.join("node-shim"));
        }
    }
    dirs.into_iter()
        .map(|dir| dir.join(&name))
        .find(|path| std::fs::metadata(path).is_ok_and(|meta| meta.is_file()))
        .ok_or_else(|| {
            format!(
                "no Node view shim ({name}) beside the blastit executable: install the \
                 blastit-node package (apt-get or dnf install blastit-node; it needs Node 22 or \
                 later) or the release archive, which both ship it; from a source checkout run \
                 make install"
            )
        })
}

/// `ADR-0018` §4, `R7`: in a deployment, the Node binary, the Blastfile's
/// directory and the entry are owned by root or init's uid and are not writable
/// by any other uid. This is the same pair of decisions the PHP gate asks, so a
/// route uid cannot swap `node` or the handler under a running boot.
///
/// An entry that does not exist yet is left to the freshness check, which names
/// the build to run; inspecting it here would print a less useful refusal.
fn provenance(config: &Config, found: &Located, entry: Option<&str>) -> Result<(), String> {
    let init_uid = current_uid();
    binary_is_protected(init_uid, found)?;
    tree_is_protected(init_uid, &config.manifest_dir)?;
    if let Some(entry_path) = entry.map(|entry| config.manifest_dir.join(entry))
        && entry_path.exists()
    {
        tree_is_protected(init_uid, &entry_path)?;
    }
    Ok(())
}

/// `ADR-0018` §4: the write rule of the `node` binary is `blastit_sys::node_binary`'s,
/// the one the view pin asks too, so both refuse the same file with the same reason.
/// Owner, directories, file capabilities and search paths are the shared object
/// decision, with the root-group admission the rule gives.
///
/// A path named differently from the file it resolves to is judged as a claim of its
/// own (`#420`): `facts_of` walks every symbolic link on the way to it, a link above
/// the file included, and each is held to the owner rule. The file is judged as the
/// claim `reached via` that path, so a refusal says how it was reached.
fn binary_is_protected(init_uid: u32, found: &Located) -> Result<(), String> {
    let binary = found.binary.as_path();
    match binary_refusal(binary) {
        Ok(None) => {}
        Ok(Some(reason)) => return Err(format!("the node binary ({}) {reason}", found.at())),
        Err(err) => {
            return Err(format!(
                "the node binary ({}) cannot be inspected ({err}), so the boot cannot tell whether \
                 another uid could replace it",
                found.at()
            ));
        }
    }
    let mut objects = Vec::new();
    let what = match &found.named {
        Some(named) => {
            objects.push(Claim::new("the node binary", named).root_group_may_write());
            format!("the node binary, reached via {}", named.display())
        }
        None => "the node binary".to_owned(),
    };
    objects.push(Claim::new(what, binary).root_group_may_write());
    Provenance {
        init_uid,
        objects,
        trees: Vec::new(),
    }
    .check_objects()
}

/// Where the boot found `node`: the file it resolves to, and the path as it was named
/// (absolute) when that differs from the file, so a refusal can say how the file was
/// reached (`#420`). A named path that differs is one with a symbolic link on the
/// way to the file, a link to a directory included.
///
/// The boot judges, pins and runs `binary` (`#394`): the view's pin opens it with
/// `O_NOFOLLOW`, which refuses a link, so the link is never what runs.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Located {
    /// The file `node` resolves to, every link followed.
    binary: PathBuf,
    /// The path as named, absolute, when it differs from `binary`.
    named: Option<PathBuf>,
}

impl Located {
    /// The file, and the path it was reached through: `/usr/bin/node, reached via
    /// /opt/node`, or just the file when the path named it directly.
    fn at(&self) -> String {
        match &self.named {
            Some(named) => format!("{}, reached via {}", self.binary.display(), named.display()),
            None => self.binary.display().to_string(),
        }
    }
}

/// The Node binary to probe: `BLASTIT_NODE` when set (the only candidate then),
/// otherwise the first `node` the scope searches.
fn resolve(override_path: Option<&Path>, scope: NodeScope) -> Result<Located, String> {
    if let Some(path) = override_path {
        return if is_executable(path) {
            located(path)
        } else {
            Err(format!(
                "BLASTIT_NODE: {} does not exist or is not an executable file; point it at Node \
                 {MIN_MAJOR} or later",
                path.display()
            ))
        };
    }
    let paths = candidates(scope);
    if let Some(path) = paths.iter().find(|path| is_executable(path)) {
        return located(path);
    }
    let where_to_look = match scope {
        NodeScope::Deployment => "in /usr/local/bin or /usr/bin",
        NodeScope::Development | NodeScope::Check => "on PATH",
    };
    let dangling = dangling_link(&paths)
        .map(|(link, target)| {
            format!(
                "{} is a dangling symbolic link to {}; ",
                link.display(),
                target.display()
            )
        })
        .unwrap_or_default();
    Err(format!(
        "no node found {where_to_look}: {dangling}install Node {MIN_MAJOR} or later (NodeSource \
         packages it), or set BLASTIT_NODE to its path"
    ))
}

/// The file `path` names with every link followed, and the path as named (absolute)
/// when it differs from that file. An error names the path and the cause, never a
/// panic on a link that vanished between the two looks.
fn located(path: &Path) -> Result<Located, String> {
    let unresolved =
        |err: std::io::Error| format!("node at {} cannot be resolved: {err}", path.display());
    let binary = std::fs::canonicalize(path).map_err(unresolved)?;
    let absolute = std::path::absolute(path).map_err(unresolved)?;
    let named = (absolute != binary).then_some(absolute);
    Ok(Located { binary, named })
}

/// The first candidate that is a symbolic link to nothing, with the path it
/// names. Reported only when no candidate is a runnable `node`.
fn dangling_link(paths: &[PathBuf]) -> Option<(&Path, PathBuf)> {
    paths.iter().find_map(|path| {
        let target = std::fs::read_link(path).ok()?;
        matches!(std::fs::metadata(path), Err(err) if err.kind() == std::io::ErrorKind::NotFound)
            .then_some((path.as_path(), target))
    })
}

/// The `node` paths the scope looks at, in the order they are tried.
///
/// A `PATH` entry that is empty or relative is never searched: the binary the
/// probe reads must be the binary the boot runs, and a relative directory would
/// resolve against whatever the working directory is at the moment of the run.
fn candidates(scope: NodeScope) -> Vec<PathBuf> {
    match scope {
        NodeScope::Deployment => FIXED_DIRS
            .iter()
            .map(|dir| Path::new(dir).join("node"))
            .collect(),
        NodeScope::Development | NodeScope::Check => std::env::var_os("PATH")
            .map(|path| {
                std::env::split_paths(&path)
                    .filter(|dir| dir.is_absolute())
                    .map(|dir| dir.join("node"))
                    .collect()
            })
            .unwrap_or_default(),
    }
}

/// True for a regular file with an execute bit.
fn is_executable(path: &Path) -> bool {
    std::fs::metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// Runs `binary --version` with an empty environment and refuses anything below
/// [`MIN_MAJOR`], naming the version it saw and `BLASTIT_NODE` as the way out.
///
/// The version is the answer's first word (`v22.11.0`): whatever a `--version` prints
/// after it is not read as the version. On success it returns that version without
/// its `v` (`22.11.0`), which the handoff keeps for the boot's `runtime` line.
fn require_version(found: &Located) -> Result<String, String> {
    let answer = Command::new(&found.binary)
        .arg("--version")
        .env_clear()
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string());
    let shown = answer
        .as_deref()
        .and_then(|text| text.split_whitespace().next())
        .unwrap_or_default();
    let version = shown.trim_start_matches('v');
    match major_of(version) {
        Some(major) if major >= MIN_MAJOR => Ok(version.to_owned()),
        Some(_) => Err(format!(
            "node at {} is {shown}; Node {MIN_MAJOR} or later is required: install Node \
             {MIN_MAJOR} or later (NodeSource packages it), or set BLASTIT_NODE to a Node \
             {MIN_MAJOR}+ binary",
            found.at()
        )),
        None => Err(format!(
            "node at {} did not print a Node version for `--version`: install Node \
             {MIN_MAJOR} or later (NodeSource packages it), or set BLASTIT_NODE to its path",
            found.at()
        )),
    }
}

/// The major version of a `MAJOR.MINOR.PATCH` version without its `v`, or `None`
/// for anything else.
fn major_of(version: &str) -> Option<u32> {
    version.split('.').next()?.parse::<u32>().ok()
}

/// The production provenance decision, reached through a link. Production refuses
/// an unprivileged boot before any gate runs, so the deployment leg is driven here
/// with the uid production would use: init is root, and a file another uid owns
/// is refused whatever link names it.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::path::{Path, PathBuf};

    use blastit_testkit::scratch::Scratch;

    use super::{NodeScope, binary_is_protected, object_is_protected, resolve};
    use crate::host::{Facts, protected};

    /// A scratch directory under the workspace's `target/`: removed when the case
    /// passes, kept for evidence when it fails (ADR-0019).
    fn new_scratch(tag: &str) -> Scratch {
        Scratch::shared(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp"),
            "node-gate",
            tag,
        )
    }

    /// The uid the stubs belong to: this process's own, or `nobody` when the
    /// suite runs as root, so the owner is never root.
    fn owner() -> u32 {
        match rustix::process::geteuid().as_raw() {
            0 => 65534,
            me => me,
        }
    }

    /// A `node` stub with `mode`, owned by [`owner`].
    fn stub(path: &Path, mode: u32) -> PathBuf {
        blastit_testkit::fs::create_dirs(path.parent().expect("a parent directory"))
            .expect("create directory");
        fs::write(path, "#!/bin/sh\necho v22.1.0\n").expect("write the stub");
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("chmod the stub");
        std::os::unix::fs::chown(path, Some(owner()), None).expect("chown the stub");
        path.to_path_buf()
    }

    /// A link at `<root>/link/node` naming `real`.
    fn link_to(root: &Path, real: &Path) -> PathBuf {
        let link = root.join("link/node");
        blastit_testkit::fs::create_dirs(link.parent().expect("a parent directory"))
            .expect("create directory");
        symlink(real, &link).expect("link the node");
        link
    }

    #[test]
    fn a_link_resolves_to_the_file_it_names() {
        let scratch = new_scratch("resolve");
        let real = stub(&scratch.path().join("real/node"), 0o755);
        let link = link_to(scratch.path(), &real);
        let resolved = resolve(Some(&link), NodeScope::Deployment).expect("a good node resolves");
        assert_eq!(
            resolved.binary,
            fs::canonicalize(&real).expect("the real node")
        );
        assert_eq!(resolved.named.as_deref(), Some(link.as_path()));
    }

    /// `#420`: a refusal of a file reached through a link names the link as well as
    /// the file, so an operator can tell the path they set from the file it leads to.
    #[test]
    fn a_refusal_of_a_file_reached_through_a_link_names_the_link() {
        let scratch = new_scratch("via");
        let real = stub(&scratch.path().join("real/node"), 0o777);
        let link = link_to(scratch.path(), &real);
        let found = resolve(Some(&link), NodeScope::Deployment).expect("resolves");
        let err = binary_is_protected(0, &found).expect_err("refused");
        assert!(
            err.contains(&format!("reached via {}", link.display())),
            "{err}"
        );
        // The owner is the stub's own uid (`owner()`), and the fix names the real file the
        // refusal judged, which is the canonical path `found.binary`.
        let owner = fs::metadata(&found.binary).expect("the real node").uid();
        let refusal = format!(
            "is other-writable (mode 777, owned by uid {owner}). Fix: chmod go-w {}.",
            found.binary.display()
        );
        assert!(err.contains(&refusal), "{err}");
    }

    /// The euid these tests run as, which owns the links they create. Init is taken
    /// to be uid 0, so that owner is foreign. As root the links would be root's and
    /// admitted, so the refusal the tests assert could not happen: they refuse to run
    /// as root, rather than pass without testing anything.
    fn foreign_euid() -> u32 {
        let euid = rustix::process::geteuid().as_raw();
        assert!(
            euid != 0,
            "this test needs a non-root euid: the links it creates would be root's, which \
             production admits, so the foreign-owner refusal it checks is unreachable; run \
             `cargo test` as a normal user"
        );
        euid
    }

    /// `#420`: a `node` reached through a symbolic link to a directory another uid owns
    /// is refused, naming that link and its owner. The walk judges every link on the
    /// way, so a link above the file counts as well as one on the file itself.
    #[test]
    fn a_directory_link_another_uid_owns_is_refused_naming_it_and_its_owner() {
        let euid = foreign_euid();
        let scratch = new_scratch("dir-link");
        stub(&scratch.path().join("real/node"), 0o755);
        // The walk reports each link in the normalised form of its real directory, so
        // the expected name is taken from the canonical scratch root.
        let base = fs::canonicalize(scratch.path()).expect("the scratch directory");
        let dir_link = scratch.path().join("dir-link");
        symlink(scratch.path().join("real"), &dir_link).expect("link the directory");
        let found = resolve(Some(&dir_link.join("node")), NodeScope::Deployment).expect("resolves");
        assert!(
            found.named.is_some(),
            "a path through a link is named: {found:?}"
        );
        let err = binary_is_protected(0, &found).expect_err("refused");
        let link = base.join("dir-link").display().to_string();
        assert!(
            err.contains(&format!(
                "{link} is a symbolic link owned by uid {euid}; only root or init's uid (0) may \
                 own it. Fix: chown -h root {link}."
            )),
            "{err}"
        );
    }

    /// `#420`: a link another uid owns is judged before the file it names, and is
    /// refused by name. The refusal is the link's, not the file's ("reached via" is
    /// the file's claim, which comes second).
    #[test]
    fn a_link_another_uid_owns_is_refused_by_name_before_its_target() {
        let euid = foreign_euid();
        let scratch = new_scratch("link-owner");
        let real = stub(&scratch.path().join("real/node"), 0o755);
        let link = link_to(scratch.path(), &real);
        // The walk names the link in the normalised form of its real directory.
        let base = fs::canonicalize(scratch.path()).expect("the scratch directory");
        let found = resolve(Some(&link), NodeScope::Deployment).expect("resolves");
        let err = binary_is_protected(0, &found).expect_err("refused");
        let link = base.join("link/node").display().to_string();
        assert!(
            err.contains(&format!(
                "{link} is a symbolic link owned by uid {euid}; only root or init's uid (0) may \
                 own it. Fix: chown -h root {link}."
            )),
            "{err}"
        );
        assert!(
            !err.contains("reached via"),
            "the link is judged first, not the file it names: {err}"
        );
    }

    #[test]
    fn production_refuses_a_link_whose_target_another_uid_owns_and_names_the_target() {
        let scratch = new_scratch("owner");
        let real = stub(&scratch.path().join("real/node"), 0o755);
        let link = link_to(scratch.path(), &real);
        let resolved = resolve(Some(&link), NodeScope::Deployment)
            .expect("resolves")
            .binary;
        let err = object_is_protected(0, "the node binary", &resolved).expect_err("refused");
        let shown = resolved.display();
        assert!(
            err.contains(&format!(
                "{shown} is a file owned by uid {}; only root or init's uid (0) may own it. Fix: \
                 chown root {shown}.",
                owner()
            )),
            "{err}"
        );
    }

    #[test]
    fn production_refuses_a_link_whose_target_is_group_writable() {
        let scratch = new_scratch("group");
        let real = stub(&scratch.path().join("real/node"), 0o775);
        let link = link_to(scratch.path(), &real);
        let resolved = resolve(Some(&link), NodeScope::Deployment)
            .expect("resolves")
            .binary;
        let err = object_is_protected(owner(), "the node binary", &resolved).expect_err("refused");
        assert!(err.contains("group- or other-writable"), "{err}");
        assert!(err.contains(&resolved.display().to_string()), "{err}");
    }

    #[test]
    fn production_admits_a_link_to_a_root_owned_system_executable() {
        let scratch = new_scratch("admitted");
        let system = fs::canonicalize("/bin/sh").expect("the system shell");
        let link = link_to(scratch.path(), &system);
        let resolved = resolve(Some(&link), NodeScope::Deployment)
            .expect("resolves")
            .binary;
        assert_eq!(resolved, system);
        // The host decides whether its shell is protected: a root-owned file in a
        // tree no other uid can write. If not, there is nothing to admit here.
        let facts = crate::host::facts_of(&resolved).expect("the system shell's facts");
        if facts.owner != 0
            || facts.writable_by_others
            || facts
                .directories
                .iter()
                .any(|folder| folder.writable_by_others)
        {
            eprintln!(
                "skipped: {} is not a root-owned, protected file on this host ({facts:?})",
                resolved.display()
            );
            return;
        }
        object_is_protected(0, "the node binary", &resolved)
            .expect("a root-owned, protected target is admitted in production");
    }

    /// `#476`: a `node` only root can write, group included (mode `0775`, gid `0`),
    /// is admitted in production. A group write is refused unless its group is
    /// root's, and the claim's root-group flag clears that bit for the decision.
    /// A file with gid `0` cannot be made unprivileged, so this decides the two
    /// halves on their own: the mode rule for the mode and gid, and `protected` for
    /// the facts the claim leaves behind. No real file is needed for either.
    #[test]
    fn production_admits_a_root_group_writable_node_by_its_mode_and_gid() {
        assert!(
            blastit_sys::node_binary::binary_write_refusal(Path::new("/x/node"), 0o100775, 0, 0)
                .is_none(),
            "a group write by root's group is not refused"
        );
        assert!(
            blastit_sys::node_binary::binary_write_refusal(Path::new("/x/node"), 0o100775, 1000, 0)
                .is_some(),
            "a group write by another group is refused"
        );
        // A root-owned node: the claim clears the group bit, so `writable_by_others`
        // is what `writable_beyond_root_group` says, and the decision admits it.
        let admitted = Facts {
            file: std::path::PathBuf::from("/usr/bin/node"),
            file_kind: blastit_sys::pin::PinnedKind::File,
            owner: 0,
            writable_by_others: false,
            writable_beyond_root_group: false,
            directories: Vec::new(),
            links: Vec::new(),
        };
        protected(&admitted, 0).expect("a root-owned node that root's group may write is admitted");
        // The same file with another group's write: the claim keeps the bit, and it is refused.
        let refused = Facts {
            writable_by_others: true,
            writable_beyond_root_group: true,
            ..admitted
        };
        protected(&refused, 0).expect_err("another group's write is refused");
    }
}
