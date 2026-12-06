//! `TESTING_PLAN.md` §6 — **provenance on a real release link and a real search
//! path, judged by a real boot** (`ADR-0010` §3, #478): a release link whose target
//! sits in a folder another uid owns is refused, a link another uid owns is
//! refused, and a release root owns is admitted. The `DT_RUNPATH` legs link a real
//! executable and judge its search path through a link, under a root-owned fixture.
//! The release legs live here, not in `e2e_prod_refusals`.
//!
//! `critical_provenance_links`, `critical_provenance_symlink` and
//! `critical_provenance_relative` decide every owner on constructed facts, so they
//! run as any uid. These legs are their real-owner twin: the folders and links are
//! owned on disk, and a production boot, which needs root, reads them.
//!
//! The `DT_RUNPATH` legs are here rather than in `critical_provenance_links`:
//! `check_objects` refuses the binary's own ancestors before it reads the search
//! path, so on a group-writable checkout (`umask 002`) a fixture under `target/`
//! can never reach the search-path verdict. A root-owned fixture folder can.
//!
//! Every leg is `#[ignore]`d, so `cargo test` neither runs nor skips them. The
//! uid-0 runner (`make e2e-root`) runs this binary under sudo. Run as another user
//! a leg fails naming that command, and never passes with nothing proven.

#![cfg(feature = "python")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

/// The boot facade, the one way a suite boots the real binary (ADR-0019).
#[path = "common/boot.rs"]
#[allow(dead_code)]
mod boot;
/// A root-owned staged binary and the root-owned fixture base, as an operator lays them out.
#[path = "common/deployment.rs"]
#[allow(dead_code)]
mod deployment;
/// Writing the executable stand-ins a boot is pointed at.
#[path = "common/exec.rs"]
#[allow(dead_code)]
mod exec;
/// The loopback ports the boot facade and the deployment fixture read.
#[path = "common/ports.rs"]
#[allow(dead_code)]
mod ports;
/// The shared fixture tree (`Tree`), which these legs build under the root-owned base.
#[path = "common/provenance_facts.rs"]
mod provenance_facts;
/// The helpers every uid-0 leg shares (`common/root_legs.rs`), also in `e2e_prod_refusals`.
#[path = "common/root_legs.rs"]
#[allow(dead_code)]
mod root_legs;
/// The HTTP client the boot facade reads its requests with.
#[path = "common/views.rs"]
#[allow(dead_code)]
mod views;

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use blastit::host::{Claim, Provenance, facts_of};
use blastit_testkit::scratch::Scratch;
use boot::BootCommand;
use deployment::WSGI_MANIFEST;
use provenance_facts::Tree;
use root_legs::{BOOT, RUNTIME_ENV, announced_ready, fixture_in, refusal_of, require_root};

/// The release layout the release legs boot, as a deployment lays one out:
/// `current` is a link to `open/releases/1`, and the boot reads its manifest and
/// application through that link. `releases_owner` owns `open/releases`, the folder
/// the link's target sits in; everything else is root's.
fn release_layout(tag: &str, releases_owner: u32) -> Scratch {
    let dir = fixture_in(&deployment::fixture_root(), tag, WSGI_MANIFEST);
    let release = dir.path().join("open/releases/1");
    blastit_testkit::fs::create_dirs(&release).expect("a release directory");
    for folder in ["open", "open/releases", "open/releases/1"] {
        fs::set_permissions(dir.path().join(folder), fs::Permissions::from_mode(0o755))
            .expect("a release folder's mode");
    }
    fs::write(release.join("Blastfile"), WSGI_MANIFEST).expect("the release's manifest");
    fs::write(
        release.join("app.py"),
        "def application(environ, start_response):\n    pass\n",
    )
    .expect("the release's application");
    for file in ["Blastfile", "app.py"] {
        fs::set_permissions(release.join(file), fs::Permissions::from_mode(0o644))
            .expect("a readable release file");
    }
    std::os::unix::fs::chown(dir.path().join("open/releases"), Some(releases_owner), None)
        .expect("the owner of the folder the link's target sits in");
    std::os::unix::fs::symlink("open/releases/1", dir.path().join("current"))
        .expect("the release link");
    dir
}

/// Boots the release `current` names as root, with `BLASTIT_PRELOAD` as the step
/// that follows the provenance check: a boot that passes the check reaches it, and
/// a boot that refuses never does. Bounded, so a boot that serves fails instead of
/// hanging the suite.
fn boot_release(
    dir: &Scratch,
    staged: &deployment::StagedBinary,
    base: &str,
) -> (Option<i32>, String, String) {
    let manifest = dir.path().join("current/Blastfile");
    let python_path = dir.path().join("current");
    let collected = BootCommand::new(staged.path())
        .dir(dir.path())
        .inherit(RUNTIME_ENV)
        .env("BLASTIT_MEM_HIGH_WATERMARK", "100")
        .env("BLASTIT_APP", "app:application")
        .env("BLASTIT_MANIFEST", &manifest)
        .env("PYTHONPATH", &python_path)
        .env("BLASTIT_UID_BASE", base)
        .env("BLASTIT_PRELOAD", "no.such.module")
        .env("BLASTIT_LOG_FORMAT", "json")
        .run(BOOT);
    (
        collected.status.and_then(|status| status.code()),
        String::from_utf8_lossy(&collected.stdout).into_owned(),
        String::from_utf8_lossy(&collected.stderr).into_owned(),
    )
}

/// A `Tree` under the root-owned deployment folder, so every folder on the walk is
/// root's and only the leg's own folders decide.
fn fixture_tree(tag: &str) -> Tree {
    Tree::under(&deployment::fixture_root(), "blastit-runpath", tag)
}

/// Links a real executable at `binary` whose dynamic section names `runpath` as its
/// `DT_RUNPATH`, the search path `check_objects` reads. The program is empty: only
/// its dynamic section is under test. `--enable-new-dtags` makes the linker write
/// `DT_RUNPATH` rather than the legacy `DT_RPATH`, and `-Xlinker` hands the path to
/// `ld` whole.
fn runpath_binary(tree: &Tree, binary: &Path, runpath: &Path) -> PathBuf {
    let source = tree.file("prog.c", "int main(void) { return 0; }\n", 0o644);
    let status = Command::new("cc")
        .arg("-o")
        .arg(binary)
        .arg(&source)
        .args([
            "-Xlinker",
            "--enable-new-dtags",
            "-Xlinker",
            "-rpath",
            "-Xlinker",
        ])
        .arg(runpath)
        .status()
        .expect(
            "this suite links a fixture binary with `cc`, and no `cc` is on PATH: install a C \
             compiler (Debian/Ubuntu: `apt install build-essential`; Alpine: `apk add build-base`)",
        );
    assert!(
        status.success(),
        "linking {} with a DT_RUNPATH failed: {status}",
        binary.display()
    );
    // The linker keeps the umask: a `0002` one leaves the binary group-writable,
    // which is the refusal these cases are not about.
    fs::set_permissions(binary, fs::Permissions::from_mode(0o755)).expect("a fixture mode");
    binary.to_path_buf()
}

/// The object decision for `path`, decided for init uid 0, the way a deployment
/// boot asks it for a binary.
fn objects(path: &Path) -> Result<(), String> {
    Provenance {
        init_uid: 0,
        objects: vec![Claim::new("the binary", path)],
        trees: Vec::new(),
    }
    .check_objects()
}

/// §6 / #478: a link whose target sits in a folder another uid owns is refused
/// before it serves, and the refusal names that folder and the `chown` that fixes
/// it. The link and the release are root's, so the folder alone decides.
#[test]
#[ignore = "needs uid 0: run `make e2e-root`"]
fn a_link_whose_target_folder_another_uid_owns_is_refused_naming_the_folder() {
    require_root("a_link_whose_target_folder_another_uid_owns_is_refused_naming_the_folder");
    let dir = release_layout("link-owner", 1001);
    let staged = deployment::StagedBinary::new("link-owner");
    let (code, stdout, stderr) = boot_release(&dir, &staged, "48910");
    let refusal = refusal_of(&stdout, &stderr);
    assert_eq!(code, Some(1), "{refusal}");
    let folder = fs::canonicalize(dir.path().join("open/releases"))
        .expect("the folder the link's target sits in")
        .display()
        .to_string();
    assert!(
        refusal.contains(&format!("{folder} is a folder owned by uid 1001"))
            && refusal.contains(&format!("chown root {folder}")),
        "the folder another uid owns is named with its fix: {refusal}"
    );
    assert!(
        !announced_ready(&stdout),
        "a refused boot serves nothing: {stdout}"
    );
}

/// #478's accepted twin: the same link, with every folder and link root's, gets
/// past the provenance check and stops at the step after it.
#[test]
#[ignore = "needs uid 0: run `make e2e-root`"]
fn a_link_through_folders_root_owns_is_admitted_by_provenance() {
    require_root("a_link_through_folders_root_owns_is_admitted_by_provenance");
    let dir = release_layout("link-root", 0);
    let staged = deployment::StagedBinary::new("link-root");
    let (code, stdout, stderr) = boot_release(&dir, &staged, "48920");
    let refusal = refusal_of(&stdout, &stderr);
    assert_eq!(code, Some(1), "{refusal}");
    assert!(
        !refusal.contains("could be replaced by another uid"),
        "root's folders and links are admitted: {refusal}"
    );
    assert!(
        refusal.contains("BLASTIT_PRELOAD"),
        "and the boot stopped at the step after the check: {refusal}"
    );
}

/// A release link another uid owns on disk is refused before the boot serves: the
/// refusal names that link, its owner's uid and the `chown -h` that fixes it, and the
/// boot never reaches the step after the check. The folders are root's, so the link
/// alone decides.
#[test]
#[ignore = "needs uid 0: run `make e2e-root`"]
fn a_release_link_owned_by_another_uid_is_refused_naming_the_link() {
    require_root("a_release_link_owned_by_another_uid_is_refused_naming_the_link");
    let dir = release_layout("link-owner-link", 0);
    let link = dir.path().join("current");
    std::os::unix::fs::lchown(&link, Some(1001), None).expect("a link owned by uid 1001");
    let staged = deployment::StagedBinary::new("link-owner-link");
    let (code, stdout, stderr) = boot_release(&dir, &staged, "48960");
    let refusal = refusal_of(&stdout, &stderr);
    assert_eq!(code, Some(1), "{refusal}");
    let shown = fs::canonicalize(dir.path())
        .expect("the fixture folder")
        .join("current")
        .display()
        .to_string();
    assert!(
        refusal.contains(&format!("{shown} is a symbolic link owned by uid 1001"))
            && refusal.contains(&format!("chown -h root {shown}")),
        "the link another uid owns is named with its owner and its fix: {refusal}"
    );
    assert!(
        !refusal.contains("BLASTIT_PRELOAD"),
        "the boot is refused before the step after the check: {refusal}"
    );
    assert!(
        !announced_ready(&stdout),
        "a refused boot serves nothing: {stdout}"
    );
}

/// A `DT_RUNPATH` through a link into a folder another uid can write is refused, and
/// the refusal names the search directory, the writable `open` folder and its mode.
/// The search directory does not exist yet, so the decision is made for the nearest
/// existing folder, the link (`host::provenance`).
#[test]
#[ignore = "needs uid 0: run `make e2e-root`"]
fn a_runpath_through_a_link_to_a_missing_directory_is_judged_where_the_link_leads() {
    require_root("a_runpath_through_a_link_to_a_missing_directory_is_judged_where_the_link_leads");
    let root = fixture_tree("runpath-refused");
    root.dir("app", 0o755);
    // The link leads into a real directory another uid can write, and the search
    // path names a subdirectory under the link that does not exist yet.
    root.dir("open", 0o777);
    root.dir("open/sub", 0o755);
    root.link(&root.at("open/sub"), "app/dist");
    let runpath = root.at("app/dist/lib");
    let binary = runpath_binary(&root, &root.at("app/prog"), &runpath);
    // The case under test: `facts_of` answers `NotFound`, and the decision is made
    // for the nearest existing directory, the link (`host::provenance`).
    let missing = facts_of(&runpath).expect_err("`lib` is not there yet");
    assert_eq!(missing.kind(), io::ErrorKind::NotFound, "{missing}");
    let err = objects(&binary)
        .expect_err("a search directory through a link into a writable directory is refused");
    assert!(err.contains("DT_RPATH/DT_RUNPATH entry"), "{err}");
    assert!(err.contains(&runpath.display().to_string()), "{err}");
    assert!(err.contains("group- or other-writable"), "{err}");
    assert!(
        err.contains(&format!(
            "{} is group- or other-writable",
            root.at("open").display()
        )),
        "the writable folder the link leads into is named: {err}"
    );
}

/// The accepted twin: the same search path through a link into a folder root owns
/// is admitted.
#[test]
#[ignore = "needs uid 0: run `make e2e-root`"]
fn a_runpath_through_a_link_to_a_missing_directory_in_a_protected_directory_is_admitted() {
    require_root(
        "a_runpath_through_a_link_to_a_missing_directory_in_a_protected_directory_is_admitted",
    );
    let root = fixture_tree("runpath-admitted");
    root.dir("app", 0o755);
    root.dir("good", 0o755);
    root.link(&root.at("good"), "app/dist");
    let runpath = root.at("app/dist/lib");
    let binary = runpath_binary(&root, &root.at("app/prog"), &runpath);
    let missing = facts_of(&runpath).expect_err("`lib` is not there yet");
    assert_eq!(missing.kind(), io::ErrorKind::NotFound, "{missing}");
    objects(&binary)
        .expect("a search directory through a link into a protected directory is admitted");
}

/// A `DT_RUNPATH` through a dangling link is an error, never an admission.
#[test]
#[ignore = "needs uid 0: run `make e2e-root`"]
fn a_runpath_through_a_dangling_link_is_an_error_not_an_admission() {
    require_root("a_runpath_through_a_dangling_link_is_an_error_not_an_admission");
    let root = fixture_tree("runpath-dangling");
    root.dir("app", 0o755);
    root.link(&root.at("nowhere"), "app/dist");
    let runpath = root.at("app/dist/lib");
    let binary = runpath_binary(&root, &root.at("app/prog"), &runpath);
    let dangling = facts_of(&runpath).expect_err("the link names nothing");
    assert_ne!(dangling.kind(), io::ErrorKind::NotFound, "{dangling}");
    let err = objects(&binary).expect_err("a search path through a dangling link cannot be judged");
    assert!(err.contains("cannot be inspected"), "{err}");
}
