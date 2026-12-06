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
    let Some(node) = manifest.node() else {
        return Ok(NodeGate::default());
    };
    let binary = resolve(config.node.as_deref(), scope)?;
    let shim = locate_shim(scope)?;
    if scope == NodeScope::Deployment {
        provenance(config, &binary, &node.entry)?;
        object_is_protected(current_uid(), "the node shim", &shim)?;
    }
    require_version(&binary)?;
    if scope != NodeScope::Development {
        build::check(&config.manifest_dir, &node.entry)?;
    }
    let advisory = advisory(scope, &config.manifest_dir.join(&node.entry), &shim);
    Ok(NodeGate {
        handoff: Some(NodeHandoff { binary, shim }),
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
fn advisory(scope: NodeScope, entry: &Path, shim: &Path) -> Option<String> {
    if scope == NodeScope::Deployment {
        return None;
    }
    let mut pinned = vec![("shim", shim)];
    if entry.is_file() {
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
/// a release archive ships it, and in `target/node-shim` for `dev` and `check`
/// (where `make node-shim` writes it, whatever the working directory was).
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
                "no Node view shim ({name}) beside the blastit executable: run make node-shim, \
                 or install the release archive that ships it"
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
fn provenance(config: &Config, binary: &Path, entry: &str) -> Result<(), String> {
    let init_uid = current_uid();
    binary_is_protected(init_uid, binary)?;
    tree_is_protected(init_uid, &config.manifest_dir)?;
    let entry_path = config.manifest_dir.join(entry);
    if entry_path.exists() {
        tree_is_protected(init_uid, &entry_path)?;
    }
    Ok(())
}

/// `ADR-0018` §4: the write rule of the `node` binary is `blastit_sys::node_binary`'s,
/// the one the view pin asks too, so both refuse the same file with the same reason.
/// Owner, directories, file capabilities and search paths are the shared object
/// decision, with the root-group admission the rule gives.
fn binary_is_protected(init_uid: u32, binary: &Path) -> Result<(), String> {
    match binary_refusal(binary) {
        Ok(None) => {}
        Ok(Some(reason)) => return Err(format!("the node binary ({}) {reason}", binary.display())),
        Err(err) => {
            return Err(format!(
                "the node binary ({}) cannot be inspected ({err}), so the boot cannot tell whether \
                 another uid could replace it",
                binary.display()
            ));
        }
    }
    Provenance {
        init_uid,
        objects: vec![Claim::new("the node binary", binary).root_group_may_write()],
        trees: Vec::new(),
    }
    .check_objects()
}

/// The Node binary to probe: `BLASTIT_NODE` when set (the only candidate then),
/// otherwise the first `node` the scope searches. The file it names is resolved
/// here, once, with every link followed: the boot judges, pins and runs that file,
/// and the view's pin opens it with `O_NOFOLLOW`, which refuses a link (`#394`).
fn resolve(override_path: Option<&Path>, scope: NodeScope) -> Result<PathBuf, String> {
    if let Some(path) = override_path {
        return if is_executable(path) {
            real_file(path)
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
        return real_file(path);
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
        "no node found {where_to_look}: {dangling}install Node {MIN_MAJOR} or later, or set \
         BLASTIT_NODE to its path"
    ))
}

/// The file `path` names with every link followed. An error names the path and
/// the cause, never a panic on a link that vanished between the two looks.
fn real_file(path: &Path) -> Result<PathBuf, String> {
    std::fs::canonicalize(path)
        .map_err(|err| format!("node at {} cannot be resolved: {err}", path.display()))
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
fn require_version(binary: &Path) -> Result<(), String> {
    let answer = Command::new(binary)
        .arg("--version")
        .env_clear()
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string());
    match answer.as_deref().and_then(major_of) {
        Some(major) if major >= MIN_MAJOR => Ok(()),
        Some(_) => Err(format!(
            "node at {} is {}; Node {MIN_MAJOR} or later is required: install Node \
             {MIN_MAJOR} or later, or set BLASTIT_NODE to a Node {MIN_MAJOR}+ binary",
            binary.display(),
            answer.unwrap_or_default()
        )),
        None => Err(format!(
            "node at {} did not print a Node version for `--version`: install Node \
             {MIN_MAJOR} or later, or set BLASTIT_NODE to its path",
            binary.display()
        )),
    }
}

/// The major version of a `vMAJOR.MINOR.PATCH` line, or `None` for anything
/// else.
fn major_of(version: &str) -> Option<u32> {
    version
        .strip_prefix('v')?
        .split('.')
        .next()?
        .parse::<u32>()
        .ok()
}

/// The production provenance decision, reached through a link. Production refuses
/// an unprivileged boot before any gate runs, so the deployment leg is driven here
/// with the uid production would use: init is root, and a file another uid owns
/// is refused whatever link names it.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::{Path, PathBuf};

    use blastit_testkit::scratch::Scratch;

    use super::{NodeScope, object_is_protected, resolve};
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
        assert_eq!(resolved, fs::canonicalize(&real).expect("the real node"));
    }

    #[test]
    fn production_refuses_a_link_whose_target_another_uid_owns_and_names_the_target() {
        let scratch = new_scratch("owner");
        let real = stub(&scratch.path().join("real/node"), 0o755);
        let link = link_to(scratch.path(), &real);
        let resolved = resolve(Some(&link), NodeScope::Deployment).expect("resolves");
        let err = object_is_protected(0, "the node binary", &resolved).expect_err("refused");
        assert!(err.contains(&resolved.display().to_string()), "{err}");
        assert!(err.contains(&format!("owned by uid {}", owner())), "{err}");
    }

    #[test]
    fn production_refuses_a_link_whose_target_is_group_writable() {
        let scratch = new_scratch("group");
        let real = stub(&scratch.path().join("real/node"), 0o775);
        let link = link_to(scratch.path(), &real);
        let resolved = resolve(Some(&link), NodeScope::Deployment).expect("resolves");
        let err = object_is_protected(owner(), "the node binary", &resolved).expect_err("refused");
        assert!(err.contains("group- or other-writable"), "{err}");
        assert!(err.contains(&resolved.display().to_string()), "{err}");
    }

    #[test]
    fn production_admits_a_link_to_a_root_owned_system_executable() {
        let scratch = new_scratch("admitted");
        let system = fs::canonicalize("/bin/sh").expect("the system shell");
        let link = link_to(scratch.path(), &system);
        let resolved = resolve(Some(&link), NodeScope::Deployment).expect("resolves");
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
