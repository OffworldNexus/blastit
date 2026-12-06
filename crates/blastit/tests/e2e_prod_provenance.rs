//! `TESTING_PLAN.md` §6 — **provenance on a real release link, judged by a real
//! boot** (`ADR-0010` §3, #478): a release link whose target sits in a folder
//! another uid owns is refused, a link another uid owns is refused, and a release
//! root owns is admitted. The release legs live here, not in `e2e_prod_refusals`.
//!
//! `critical_provenance_links`, `critical_provenance_symlink` and
//! `critical_provenance_relative` decide every owner on constructed facts, so they
//! run as any uid. These legs are their real-owner twin: the folders and links
//! are owned on disk, and a production boot, which needs root, reads them.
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
/// The helpers every uid-0 leg shares (`common/root_legs.rs`), also in `e2e_prod_refusals`.
#[path = "common/root_legs.rs"]
#[allow(dead_code)]
mod root_legs;
/// The HTTP client the boot facade reads its requests with.
#[path = "common/views.rs"]
#[allow(dead_code)]
mod views;

use std::fs;
use std::os::unix::fs::PermissionsExt;

use blastit_testkit::scratch::Scratch;
use boot::BootCommand;
use deployment::WSGI_MANIFEST;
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
