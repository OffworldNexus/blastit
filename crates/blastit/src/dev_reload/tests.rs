//! The dev reload policy, tested on real report sockets and real files. Nothing
//! here is a mock: a view's end is a socket the test keeps open or closes.
//!
//! The hot rule (`ADR-0018` point 6) is the policy's: a window of hot files refreshes
//! the views that hold them, and anything else reloads every view. The skip rule is
//! the path classifiers': names apply below the app root, and only the environment
//! names apply outside it.

use std::os::fd::OwnedFd;
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::config::{ReloadConfig, is_cached, is_skipped};
use super::reload::Effect;
use super::watch::Policy;
use super::{Class, report_socket};

/// Two real files of this crate, absolute and different.
const LIB: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/lib.rs");
const MANIFEST: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");

fn policy() -> Policy {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let manifest = root.join("Blastfile");
    Policy::new(ReloadConfig::new(root, manifest, "ext4".to_owned()))
}

/// Registers one source with a real report socket. The view's end is returned, and
/// the caller keeps it alive: dropping it is a view that is gone.
fn view(policy: &mut Policy, index: u16) -> UnixDatagram {
    let (read, write) = report_socket().expect("a report socket pair");
    policy
        .reports()
        .register(OwnedFd::from(read), index, Class::Loaded, false);
    write
}

/// The source holds `path` as `class`, as an absorbed batch would make it.
fn hold(policy: &mut Policy, index: u16, class: Class, path: &str) {
    let absorbed = policy
        .reports()
        .absorb(index, class, false, &[PathBuf::from(path)], false, 64);
    assert!(absorbed.dropped.is_empty(), "{absorbed:?}");
}

/// A save to `path` at `now`.
fn save(policy: &mut Policy, path: &str, now: Instant) {
    policy.note_change(Path::new(path), now);
}

/// The window's effects, once the quiet window has passed.
fn due(policy: &mut Policy, now: Instant) -> Vec<Effect> {
    policy.tick(now + Duration::from_secs(1))
}

#[test]
fn a_window_of_hot_files_only_refreshes_the_views_that_hold_them() {
    let mut policy = policy();
    let now = Instant::now();
    let _view = view(&mut policy, 0);
    hold(&mut policy, 0, Class::Hot, LIB);
    save(&mut policy, LIB, now);
    let effects = due(&mut policy, now);
    assert!(
        matches!(effects.as_slice(), [Effect::Hot { files, sources }]
            if files == &[PathBuf::from(LIB)] && sources == &[0]),
        "{effects:?}"
    );
}

#[test]
fn a_cold_file_in_the_same_window_fires_the_all_views_reload() {
    let mut policy = policy();
    let now = Instant::now();
    let _hot = view(&mut policy, 0);
    let _cold = view(&mut policy, 1);
    hold(&mut policy, 0, Class::Hot, LIB);
    hold(&mut policy, 1, Class::Loaded, MANIFEST);
    save(&mut policy, LIB, now);
    save(&mut policy, MANIFEST, now);
    let effects = due(&mut policy, now);
    assert!(
        matches!(effects.as_slice(), [Effect::Reload(reload)] if reload.files.len() == 2),
        "{effects:?}"
    );
}

#[test]
fn a_path_held_hot_by_one_view_and_loaded_by_another_reloads_every_view() {
    let mut policy = policy();
    let now = Instant::now();
    let _hot = view(&mut policy, 0);
    let _loaded = view(&mut policy, 1);
    hold(&mut policy, 0, Class::Hot, LIB);
    hold(&mut policy, 1, Class::Loaded, LIB);
    save(&mut policy, LIB, now);
    let effects = due(&mut policy, now);
    assert!(
        matches!(effects.as_slice(), [Effect::Reload(reload)] if reload.files == [PathBuf::from(LIB)]),
        "{effects:?}"
    );
}

#[test]
fn a_hot_view_whose_end_is_gone_turns_its_window_into_the_all_views_reload() {
    let mut policy = policy();
    let now = Instant::now();
    let gone = view(&mut policy, 0);
    hold(&mut policy, 0, Class::Hot, LIB);
    drop(gone);
    // The notice cannot be delivered, and the write says so.
    let notified = policy.reports().notify_hot(&[PathBuf::from(LIB)]);
    assert!(notified.failed, "{notified:?}");
    save(&mut policy, LIB, now);
    let effects = due(&mut policy, now);
    assert!(
        matches!(effects.as_slice(), [Effect::Reload(reload)] if reload.files == [PathBuf::from(LIB)]),
        "{effects:?}"
    );
}

#[test]
fn out_of_root_paths_skip_only_environment_directories() {
    let root = Path::new("/srv/app");
    // Below the root the project's own names apply: its build output is skipped.
    assert!(is_skipped(root, Path::new("/srv/app/target/debug/x")));
    assert!(is_cached(Path::new("/srv/app/dist/client/x.js"), root));
    // Outside it, an ancestor named like a build or cache directory is not the
    // project's: a monorepo package's `dist/` is watched.
    assert!(!is_skipped(
        root,
        Path::new("/home/u/target/packages/ui/src/x.ts")
    ));
    assert!(!is_cached(Path::new("/home/u/packages/ui/dist/x.js"), root));
    // An environment outside the root is still skipped.
    assert!(is_skipped(
        root,
        Path::new("/home/u/packages/ui/node_modules/dep/index.js")
    ));
    assert!(is_skipped(
        root,
        Path::new("/home/u/venvs/x/.venv/lib/m.py")
    ));
}
