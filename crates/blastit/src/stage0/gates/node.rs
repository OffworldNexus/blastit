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
use blastit_view_node::group_or_other_writable;

use super::provenance::{object_is_protected, tree_is_protected};
use super::{NodeGate, NodeScope};
use crate::config::{Config, NodeHandoff};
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
    let advisory = advisory(
        scope,
        &config.manifest_dir.join(&node.entry),
        &binary,
        &shim,
    );
    Ok(NodeGate {
        handoff: Some(NodeHandoff { binary, shim }),
        advisory,
    })
}

/// The advisory `dev` and `check` print for each pinned file production would
/// refuse on its mode alone (`R7`): one `node:` line, in the style of the other
/// dev warnings, naming every such file, its mode and the `chmod go-w` that fixes
/// it. `None` in a deployment, which refuses them, and when no pinned file is
/// group- or other-writable.
fn advisory(scope: NodeScope, entry: &Path, binary: &Path, shim: &Path) -> Option<String> {
    if scope == NodeScope::Deployment {
        return None;
    }
    let mut pinned = vec![("binary", binary), ("shim", shim)];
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
    let paths: Vec<String> = writable
        .iter()
        .map(|(_, path, _)| path.display().to_string())
        .collect();
    let (verb, pronoun) = if writable.len() == 1 {
        ("is", "it")
    } else {
        ("are", "them")
    };
    Some(format!(
        "node: {} {verb} group- or other-writable; production refuses {pronoun}, so run chmod go-w {}",
        items.join(", "),
        paths.join(" ")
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
    object_is_protected(init_uid, "the node binary", binary)?;
    tree_is_protected(init_uid, &config.manifest_dir)?;
    let entry_path = config.manifest_dir.join(entry);
    if entry_path.exists() {
        tree_is_protected(init_uid, &entry_path)?;
    }
    Ok(())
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

    use super::{NodeScope, object_is_protected, resolve};

    /// A directory under the workspace's `target/`, removed on drop.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../target/tmp")
                .join(format!("node-gate-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create the scratch directory");
            Self(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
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
        fs::create_dir_all(path.parent().expect("a parent directory")).expect("create directory");
        fs::write(path, "#!/bin/sh\necho v22.1.0\n").expect("write the stub");
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("chmod the stub");
        std::os::unix::fs::chown(path, Some(owner()), None).expect("chown the stub");
        path.to_path_buf()
    }

    /// A link at `<root>/link/node` naming `real`.
    fn link_to(root: &Path, real: &Path) -> PathBuf {
        let link = root.join("link/node");
        fs::create_dir_all(link.parent().expect("a parent directory")).expect("create directory");
        symlink(real, &link).expect("link the node");
        link
    }

    #[test]
    fn a_link_resolves_to_the_file_it_names() {
        let scratch = Scratch::new("resolve");
        let real = stub(&scratch.0.join("real/node"), 0o755);
        let link = link_to(&scratch.0, &real);
        let resolved = resolve(Some(&link), NodeScope::Deployment).expect("a good node resolves");
        assert_eq!(resolved, fs::canonicalize(&real).expect("the real node"));
    }

    #[test]
    fn production_refuses_a_link_whose_target_another_uid_owns_and_names_the_target() {
        let scratch = Scratch::new("owner");
        let real = stub(&scratch.0.join("real/node"), 0o755);
        let link = link_to(&scratch.0, &real);
        let resolved = resolve(Some(&link), NodeScope::Deployment).expect("resolves");
        let err = object_is_protected(0, "the node binary", &resolved).expect_err("refused");
        assert!(err.contains(&resolved.display().to_string()), "{err}");
        assert!(err.contains(&format!("owned by uid {}", owner())), "{err}");
    }

    #[test]
    fn production_refuses_a_link_whose_target_is_group_writable() {
        let scratch = Scratch::new("group");
        let real = stub(&scratch.0.join("real/node"), 0o775);
        let link = link_to(&scratch.0, &real);
        let resolved = resolve(Some(&link), NodeScope::Deployment).expect("resolves");
        let err = object_is_protected(owner(), "the node binary", &resolved).expect_err("refused");
        assert!(err.contains("group- or other-writable"), "{err}");
        assert!(err.contains(&resolved.display().to_string()), "{err}");
    }

    #[test]
    fn production_admits_a_link_to_a_root_owned_system_executable() {
        let scratch = Scratch::new("admitted");
        let system = fs::canonicalize("/bin/sh").expect("the system shell");
        let link = link_to(&scratch.0, &system);
        let resolved = resolve(Some(&link), NodeScope::Deployment).expect("resolves");
        assert_eq!(resolved, system);
        // The host decides whether its shell is protected: a root-owned file in a
        // tree no other uid can write. If not, there is nothing to admit here.
        let facts = crate::host::facts_of(&resolved).expect("the system shell's facts");
        if facts.owner != 0 || facts.writable_by_others || facts.directory_writable_by_others {
            eprintln!(
                "skipped: {} is not a root-owned, protected file on this host ({facts:?})",
                resolved.display()
            );
            return;
        }
        object_is_protected(0, "the node binary", &resolved)
            .expect("a root-owned, protected target is admitted in production");
    }
}
